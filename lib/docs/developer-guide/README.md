# The drasi-lib developer guide

**drasi-lib is an embedded data-processing runtime for Rust applications.**
You connect **components** into a **graph** to ingest data, transform it,
maintain **state**, and perform actions. A graph can use custom processing logic,
**Continuous Queries** that maintain answers as data changes, or both. An extensible
library of **plugins** connects the graph to external systems, handling
change detection or ingestion and notification delivery for supported
integrations. Your application controls the graph's configuration, resources,
and lifecycle.

This is the **definitive developer guide for drasi-lib**: building applications
and extending the runtime with plugins of every role. It teaches you to design,
build, extend, and operate data-processing applications. It covers the library's programming
model and capabilities, from data ingestion and component composition to
Continuous Queries, state, recovery, configuration, lifecycle management, and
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
3. [Write Continuous Queries](#3-write-continuous-queries)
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
22. [Write a Continuous Model plugin](#22-write-a-continuous-model-plugin)
23. [Write a bootstrap provider plugin](#23-write-a-bootstrap-provider-plugin)
24. [Write services and resource plugins](#24-write-services-and-providers)
25. [Test, package, sign and publish a plugin](#25-test-package-sign-and-publish-a-plugin)

[Appendix A: Vocabulary](#appendix-a-vocabulary) |
[Appendix B: API and example navigation](#appendix-b-api-and-example-navigation) |
[Appendix C: Query-language essentials](#appendix-c-query-language-essentials) |
[Appendix D: Settings reference](#appendix-d-settings-reference)

## Part I - Build a working application

Part I builds a working application. You run Stockroom from your own copy,
then learn the data model it maintains, the Continuous Queries that maintain
its answers, and the view an application keeps of them. At the end of the
part you can build an in-memory drasi-lib application that responds to
changes in its data; if that is all you need, you can stop there.

### 1. Run your first application

Keep Stockroom running while you edit an inventory file. You will lower a
product's quantity, see it enter the low-stock view, and restock it to make
the alert disappear. You control the input by editing and saving that file. At
the end of this chapter you will have Stockroom running from your own copy of
the starter and answering your edits.

#### Copy and run the starter

Install Rust through rustup. Start in the root of the drasi-core repository checkout
containing this book. The examples use that checkout's APIs, rather than an
arbitrary crates.io release. To get this branch:

```sh
git clone --branch agentofreality-parallel-computation-graph-recovery https://github.com/drasi-project/drasi-core.git drasi-core
cd drasi-core
```

If you already have this branch checked out, use it. Keep the book and its
`stockroom` folder together with the matching library revision; a different
branch or a registry package is not a substitute.

The final directory name **`drasi-core`** is significant: the supplied Cargo
paths expect it beside your application. The [starter project](stockroom)
includes its manifest, lockfile, pinned toolchain, source, and data files.
From the root of that checkout, copy it to a fresh sibling directory:

```sh
cp -R lib/docs/developer-guide/stockroom ../stockroom
cd ../stockroom
cargo run --locked
```

**Platform status:** Linux and macOS steps are tested. The PowerShell commands
and Windows prerequisites are untested.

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
  snapshot-priority.yaml  summary.yaml  secrets.yaml  identity.yaml
  tracked.yaml  current.yaml  stored.yaml  view.yaml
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

Begin with `inventory.json` and `src/main.rs`. The plugin lessons of
Chapters 5 and 18 use `src/network.rs`. The YAML files are graph definitions,
which Chapter 9 and later chapters run through `src/connect.rs`. Part III
uses `src/persistence.rs` and Part IV `src/managed.rs`. Stockroom's own
plugin, written in Part V, is in `src/extensions/`, and `plugin/` packages it
as a library a program loads (Chapter 25). `src/ledger.rs` is Stockroom's own
state store, linked into the program (Chapter 24). `src/cli.rs` handles
Ctrl-C, error messages and the signing-key command (Chapter 25). Cargo
features select the optional integration and storage dependencies.

The starter's `Cargo.toml` names the crates a drasi-lib application depends
on, as path dependencies on your checkout:

| Crate | What Stockroom uses it for |
|---|---|
| `drasi-lib` | The instance, its graph, components and their lifecycle |
| `drasi-core` | The element model, the query evaluator and the in-memory state store |
| `drasi-host-sdk` | Loading plugins, linked into the program or from a library |
| `drasi-continuous-model-query` | The query plugin, which runs Continuous Queries |

#### Build prerequisites

The included `rust-toolchain.toml` selects the compiler. Rust needs the platform's
linker; the SQLite and RocksDB lessons also compile C/C++ code and use libclang:

| Platform | Initial build | SQLite/RocksDB lessons |
|---|---|---|
| macOS | Xcode Command Line Tools | The tools' C/C++ compiler and libclang normally suffice |
| Linux | C/C++ build tools, such as `build-essential` | Clang and libclang development libraries when absent |
| Windows | Visual Studio C++ Build Tools and a Windows SDK | A discoverable libclang; untested |

For example, the Debian/Ubuntu packages those lessons need are
`build-essential clang libclang-dev`. If bindgen cannot locate libclang,
set `LIBCLANG_PATH` to the directory containing its shared library.
No lesson needs libjq or CMake.

Both the starter and repository root track `Cargo.lock`. Commands use `--locked`
so dependency resolution cannot silently change underneath a lesson. Use the
lockfile and source from the same revision. A lockfile mismatch is a setup
problem to resolve, rather than a reason to remove `--locked`.

The first build can take a little time. Once the application is ready, it prints:

```text
Starting Stockroom for low-stock. Press Ctrl-C to stop.
Ready. Watching inventory.json for saved changes.
```

Leave this terminal running.

Stockroom sends diagnostic warnings to stderr and result lines to stdout.
For more diagnostics use `RUST_LOG=info cargo run --locked`; in PowerShell set
`$env:RUST_LOG = "info"` first. Stockroom sets up this logging itself before it
builds DrasiLib; [Chapter 8](#own-the-applications-logging) explains how.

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

Restocking removes the row because the product no longer matches `WHERE`.
Deleting the product removes it because the product no longer exists. A
reaction that keeps the low-stock view must handle both.

Try changing a quantity between two values above the minimum. There is no new
low-stock output: the input changed, but the answer did not. Saving the same
inventory again likewise produces no notification.

The file source checks for a valid snapshot every 250 milliseconds and emits
changes only for products that were added, modified, or removed. While
Stockroom runs, invalid JSON or a read error produces a warning and leaves the
last valid inventory intact; fix and save the file to continue. If the file is
invalid when Stockroom starts, Stockroom stops with the error: fix the file and
run it again. The source samples the file's current state, so edits between
reads can be coalesced; it is not a durable change log.

Restore the original product with quantity 8 before continuing. Press **Ctrl-C**
when you want to stop; the application awaits runtime shutdown.

#### Understand the query

Here is the query:

```cypher
MATCH (p:Product)
WHERE p.quantity < p.minimum
RETURN p.sku AS sku, p.quantity AS quantity
```

Stockroom turns each object in the file into a node with the label `Product`.
`MATCH (p:Product)` matches every such node and calls it `p`. `WHERE` decides
which products belong in the answer.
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
valid file snapshots and turns product changes into change envelopes
(Chapter 2). The query updates its answer, and `Alerts` maintains and prints
the resulting view. Bounded pipes connect the components.

A **source** produces changes; a **continuous model**, such as a **query**, processes them;
a **reaction** receives them and acts on them. A component that receives
another component's output is that component's **subscriber**. **Ports** name a component's inputs and outputs,
**edges** connect ports, and **pipes** implement transport and buffering.
A **stream** is the ordered sequence of changes one output emits; a
`StreamId` such as `inventory/out` names it. Each component also
declares what it guarantees as **claims**, such as whether its progress
survives a restart, so the graph can check connections before data flows
([Chapter 5](#declare-what-a-component-guarantees)).
The reaction is where the application responds to changes. Reaction plugins
deliver the same changes to external systems.

#### Build components and give them names

A `DrasiLib` value is an **instance**. It owns one **graph**: the connected
components, their resources and their lifecycle.

Stockroom writes a small source and reaction itself: plain Rust types that
implement drasi-lib's `Source`, `Reaction` and `Component` traits. Its query
isn't built into DrasiLib. It comes from the query plugin, the
`drasi-continuous-model-query` crate, which Stockroom links and loads once
with `drasi_host_sdk::plugins::PluginLibrary::from_definition`. The plugin
supplies a query factory, and Stockroom gives DrasiLib the factory and the
query's settings in the batch of components it builds the instance from.
Chapter 5 shows a shorter way to declare a query
(`DrasiLib::add_continuous_model`), and Chapter 9 shows graph definitions.

Use an existing component when it supports your integration. The small
file source makes the first exercise self-contained; Chapter 5 replaces it
with a packaged HTTP source and adds a server-sent events (SSE) reaction
without writing network handlers.

The [complete source](stockroom/src/main.rs) and its adjacent modules form the
running companion for all five parts of the book. Its
memory-backed processing state and small file source are starting points:
state stores and source and reaction plugins support persistent state and
other external systems.

Each component has two separate values: a **name** for people and an **ID** for
the runtime. A `ComponentName`, such as `inventory`, is unique within the
instance and can be changed. A `ComponentId` is an immutable UUID. Connections
and stored state refer to IDs, so renaming a component does not disconnect it.

Stockroom builds its components itself and gives them fixed IDs:
`component_id(757)` turns a number into a UUID. Its builder's
`with_allow_external_component_ids(true)` lets the instance accept both the
objects the program built and the IDs it chose; without it, DrasiLib refuses
the batch. Applications normally let DrasiLib assign IDs, or derive them
predictably (Chapter 16).

The first lesson declares one query for the low-stock answer. The companion's
`query_factory` loads the query plugin once and returns its query factory;
Stockroom's `PluginQuery` helper builds the query's specification from that
factory and declares the resources the query uses. `low_stock_query` creates
it and obtains its readiness handle:

<!-- excerpt: stockroom/src/main.rs#query-construction -->
```rust
let query = PluginQuery::new(
    component_id(757),
    LOW_STOCK,
    "low-stock/out",
    &QueryExecutionSettings::default(),
    Arc::new(InMemoryStateStore),
)?;
let readiness = query.readiness();
```

The imports and query text are at the top of the companion. The memory
store, `InMemoryStateStore`, supplies the state needed to evaluate the
query. `PluginQuery::new` writes the plugin's settings: the query text, its
output stream and `outboxCapacity`, which bounds the recent outputs the query
retains for its subscribers. It is not the capacity of the connecting pipe.
Chapter 6 separates the buffers, and Part III keeps unhandled output across a
restart. `query.readiness()` returns a `QueryReadiness`, Stockroom's helper
for waiting until the query has started. The application receives the query's results only
through its reactions: DrasiLib has no call that reads or subscribes to a
query's results directly. Obtain the readiness handle before adding the query to the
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

Each component has a **descriptor** (`ComponentDescriptor`): its ID and its
ports. Each port names the **schema** of the records it carries; all of
Stockroom's ports use the graph-change schema, `GraphChangeCodec::schema()`.
An output has a named port and a stream identity. The companion's `endpoint`
helper builds a component/port pair; in the examples, 757 is the query, 758
the inventory source and 759 the alerts reaction:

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
`alerts` in the same way. `bind_stream` names an output's stream, and
`connect` joins two ports. The graph checks that both ports exist and that
their schemas match. If something a component needs is missing, such as the
component at the other end of an edge, the component waits for it, and
`start()` still succeeds. So Stockroom waits for each component it needs and,
on timeout, reports what that component is waiting for.

If a requested component fails to start, `start()` returns an error with a
`PartialStartError` cause. Independent components may already be running, so
check each component's observed state (`ComponentHandle::observed()`,
Chapter 7) and call `stop()` or `shutdown()` before retrying. `is_running()`
says that the instance still owns started work, not that every component is
ready.

Finally, the application builds DrasiLib with the batch:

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

Starting the instance drives the file source, query, and reaction together.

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
readiness
    .wait_ready(&core)
    .await
    .context("wait for query 'low-stock' readiness")?;
```

The complete program waits for all three components. Its `cli::wait_started`
helper includes the component name and observed dependency waits in timeout
errors. `QueryReadiness::wait_ready` bounds its wait with a deadline and reports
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

**Try it.** Lower bolts to 3 and, in the same save, add a second product:
`{"sku": "nuts", "quantity": 1, "minimum": 4, "warehouse": "west"}`. The
terminal shows both rows:

```text
low-stock: [{"quantity":1,"sku":"nuts"},{"quantity":3,"sku":"bolts"}]
```

Restock bolts to 8, and only nuts remains:

```text
low-stock: [{"quantity":1,"sku":"nuts"}]
```

Remove nuts again before you go on.

**Summary.** You have a complete embedded application with a live query, explicit
data connections, bounded pipes, and awaited startup and shutdown. Next, make
the meaning of its input precise; query correctness begins with data identity.

### 2. Model changing data

Stockroom needs to distinguish a product changing from a different product
arriving. In this chapter, the input becomes a property graph with stable
identities, explicit update semantics, and source time. At the end of this
chapter you will know how Stockroom's source turns each saved file into
inserts, replacements and deletions of stable elements.

#### Describe entities, not query results

A property graph contains **nodes** and **relationships**, which are both
**elements**. Each has an identity, labels, properties, and an effective time. A node might represent a product or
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
`ElementReference`'s `namespace` and `element_id` fields, and it prints as
`namespace:element_id`. The namespace names a set of data, never a
component's editable name. Stockroom's file source chooses its namespace,
`inventory`. Source plugins such as PostgreSQL and HTTP use their component
ID, which stays the same when the component is renamed
([Chapter 20](#publish-changes-from-next)). The gRPC source uses the
namespace each change carries. Either way, `inventory:bolts` and
`catalog:bolts` are different elements. The `"Product"`
label describes the element's type; it does not identify an individual
product. A mutable property such as a display name is usually a poor element ID.
Renaming the `inventory` component leaves the `"inventory"` dataset namespace
unchanged. Conversely, changing that namespace makes the data describe different
elements even if the same component publishes it.

Use namespace-qualified references for relationship endpoints too.
`Element::Relation` contains `in_node` and `out_node` references as well as its
own metadata and properties. In `(a)-[:STORED_IN]->(b)`, `in_node` refers to
`a`, the node the relationship starts from, and `out_node` to `b`. Changing a referenced node does not create a new
relationship identity. When the relationship itself has a business identity or
properties, publish it as an element rather than inferring it from equal values.

#### Distinguish inserts, patches, and deletions

The file source has a complete product image for each update. Other sources
may know only the changed fields. For a quantity-only update, they can send:

<!-- illustration: quantity-patch -->
```rust
fn quantity_update(sku: &str, quantity: i64, time: u64) -> SourceChange {
    SourceChange::update(Element::Node {
        metadata: metadata(sku, time),
        properties: ElementPropertyMap::from(serde_json::json!({"quantity": quantity})),
    })
}
```

`SourceChange::update` sets the element's properties and removes nothing. An
update's `removed_properties` names properties to delete from the element;
`SourceChange::update_with_removals` builds one, and refuses a name that the
update also sets (`SourceChangeError::ConflictingProperty`), as the query does
for such an update. An empty set is the usual case, but it is explicit:
removing a property is different from setting it to null.

After this update the query still has the product's `sku` and `minimum`,
because an `Update` merges into the stored element. The four kinds of change
mean:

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
rich values DrasiLib represents (unsigned integers, durations, ranges and
references, for example). `ElementValue` and `ElementPropertyMap` preserve the
typed model, and the graph-change records carry those values without reducing
them to JSON. A string that looks like a date is still a string unless you
construct or parse a temporal value.

#### Follow an element into an envelope

The source encodes each `SourceChange` into a **ChangeEnvelope**: the change,
as an operation on a record that holds the element's identity and image,
together with the stream it was emitted on, its sequence and optional
timestamp. A subscriber decodes the envelope; Chapter 4 reads a query's
output envelopes this way. The standard graph encoding keeps rich values and
their numeric meaning, but not always the integer variant: a nonnegative
integer you send as a signed integer may come back as an unsigned one, with
the same value. Convert values to JSON only to display them.

<a id="keep-the-layers-of-identity-separate"></a>

#### Keep identity scopes separate

Start with three everyday distinctions:

| Value | Example | Meaning |
|---|---|---|
| Component name | `inventory` | Editable name used by application code and operators |
| Component ID | A `ComponentId` UUID | Stable identity used by graph connections and processing state |
| Element reference | `inventory:bolts` | A particular product in a dataset |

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
they address the same query. Names are unique across all roles in an instance.
Renaming does not change connections, saved state, or an already obtained handle.
If another component later takes the old name, a new name lookup finds that
new component; an ID lookup still identifies the original.

A name-based operation resolves the name to an ID once, when DrasiLib accepts
the operation; a later rename or name reuse doesn't redirect an operation
already in flight. Use `*_by_name(&ComponentName)` for a current human-facing
selection and `*_by_id(&ComponentId)` when retaining a specific component's
identity. A handle also records which built object it refers to, called its
**generation**. If the component's object is replaced, for example by a
configuration change in Part IV, the old handle stops working, even though the
UUID stays the same.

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
as `out`, the label Stockroom prints (`low-stock`) and a `StreamId` are
separate strings. Renaming a component does not rewrite them. This is why
Stockroom's data namespace and notification label can remain unchanged after
a component rename.

**Try it.** Run
`cargo test --locked component_identity_and_lifecycle -- --nocapture`.
The test renames a component, reuses its former name for a second component,
and checks that the original ID and handle still select the original object.
Among the test's output are these two lines, with the UUIDs in place of
`<id>`:

```text
Renamed component <id>; reused 'alerts' for <id>.
Lifecycle: [...]
```

Chapter 7 explains the lifecycle trace.

#### Supply meaningful time

`effective_from` is the source's effective time in **milliseconds**. It is not
an output sequence or the time a downstream subscriber happened to receive the
change. Stockroom timestamps changes when it reads a valid file snapshot, using
Unix epoch milliseconds. That is an observation time: the file source does not
claim to know the exact instant a person made each edit. A connector with an
upstream change timestamp should preserve that timestamp instead.

For source data, which is ordered by source time, the evaluator reports and
skips mutations that are strictly older than the element's accepted source
time. Equal-time changes follow admitted order.
Deleting an absent element still records the deletion's effective time, so an older
insertion cannot resurrect it after recovery. The query keeps these deletion
times.

Don't use a receive timestamp to disguise unavailable source time. If the
upstream system gives no reliable time, stamp each change when the source
observes it, as Stockroom does, and say so in the source's documentation.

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
            Some(self.read_at.into()),
        )?,
    }));
}
```

`GraphChangeCodec` translates the typed graph change into a `ChangeEnvelope`
and encodes it, so the source never builds the bytes itself. The last argument
is the envelope's source timestamp: the time the source read the file, the
same time the element's `effective_from` holds in milliseconds. A source-time
merge orders by it (Chapter 6).

`execution_context` carries tracing metadata alongside the envelope. It is
never stored and never changes processing results. A source that receives
trace headers, such as an HTTP request's `traceparent`, builds it with
`ExecutionContext::from_w3c_headers`; the file source has no incoming trace, so
it uses the default. A continuous model copies its input's `execution_context`
to each output, as `Audit` does in Chapter 5.
[Chapter 8](#enable-observability-in-your-application) shows how to export traces.

Returning `Ok(None)` means **finite exhaustion**, not "no data right now."
A listening source should wait while idle. A lost database connection should
surface an error or an explicit recovery operation, not masquerade as normal
end of input.

`Inventory` also implements `Component`. Its descriptor declares
one output, `out`, with the `GraphChangeCodec` schema. It claims nothing,
because its progress lives in memory; Chapter 5 explains claims. Its
`initialize` hook validates
and loads the file once for that object. A later stop/start preserves any changes still awaiting
emission. The graph owns the polling work, so the source has no independently
spawned watcher to stop or join. Chapter 7 shows all of its lifecycle hooks.

**Summary.** Stable namespace-qualified identity makes updates and deletions
meaningful. Explicit images and timestamps prevent accidental replacement,
stale resurrection, and invented ordering. The source now supplies facts the
query can maintain rather than approximations of the desired answer.

### 3. Write Continuous Queries

The first query finds individual low-stock products. Extend that answer to
warehouse totals, joined catalog data, and conditions that depend on time.
These are changes to the maintained calculation, not new polling loops. At the
end of this chapter you will have run queries that total, join and wait, each
maintained as the file changes.

#### Think in changing answer sets

For each accepted input, DrasiLib updates the query's graph and emits differences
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
selects the parser; both use the continuous evaluator. GQL is the ISO graph
query language, not GraphQL. Its `MATCH`, `WHERE` and `RETURN` read as
Cypher's do, so the low-stock query is the same text in GQL; GQL also has an
explicit `GROUP BY` for aggregates. To run a query as GQL, add
`"language": "gql"` to the settings `PluginQuery::new` writes, or declare it
with `Query::gql` (Chapter 5). Use the syntax and functions the parsers
support rather than assuming compatibility with every feature of another
graph database ([Appendix C](#appendix-c-query-language-essentials)).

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

`p.warehouse` isn't an aggregate, so the query groups rows by warehouse, as
SQL's `GROUP BY` would. Its initial total comes from the current file:

```text
stock-by-warehouse: [{"total":8.0,"warehouse":"west"}]
```

This first total can print before `Ready.`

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
the projection. A `sum` in the final `RETURN` can keep a default-valued row
after its last contribution disappears, as this example does. To remove
zero-total groups, filter **after aggregation**:

```cypher
MATCH (p:Product)
WITH p.warehouse AS warehouse, sum(p.quantity) AS total
WHERE total > 0
RETURN warehouse, total
```

Keep the original `west` product at quantity 8. In `totals` mode, add a second
product and save. Every product needs all four fields, `minimum` included,
even though this query doesn't use it; Stockroom refuses a product without
one with a warning and keeps the old inventory:

```json
{"sku": "washers", "quantity": 3, "minimum": 5, "warehouse": "east"}
```

```text
stock-by-warehouse: [{"total":3.0,"warehouse":"east"},{"total":8.0,"warehouse":"west"}]
```

Remove only that second product and save again. The `east` group stays, at
0.0:

```text
stock-by-warehouse: [{"total":0.0,"warehouse":"east"},{"total":8.0,"warehouse":"west"}]
```

Repeat those edits with `cargo run --locked -- totals-filtered`. Removing the
`east` product now removes its row, leaving
`stock-by-warehouse: [{"total":8.0,"warehouse":"west"}]`. The whole result
becomes `[]` only when every group fails the post-aggregation filter. This
contrast separates an empty group from an empty answer.

Continuous answers are not an ordered page. `ORDER BY`, `LIMIT`, and `SKIP`
are not supported. Sort and page a maintained application view when presenting
results to a user.

A Continuous Query only reads the graph: both parsers refuse `SET` and
`DELETE`, and the Cypher parser names the clause
(`no SET clause: a continuous query is read-only`). A `MATCH` after `WITH` is
refused too (`Unsupported query feature: MATCH after WITH`). Write every
pattern in the first `MATCH`, or chain a second query
([Chapter 5](#chain-maintained-outputs)).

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
The result changes even though you did not touch inventory:

```text
warehouse-alerts: [{"quantity":3,"sku":"bolts","warehouse":"West depot"}]
```

Remove the catalog entry, leaving `[]`, and the inner join retracts the row:

```text
warehouse-alerts: []
```

Restore both files afterward.

Here `inventory` supplies products with `warehouse`, and `catalog`
supplies warehouses with `code` and `name`. Stockroom connects both sources to
the query's `in` port. They contribute elements to one query graph; they are
not two previously computed result sets.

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

Pass these execution settings to `PluginQuery::new`, which writes their
joins into the plugin's `joins` setting. The join is maintained when
either side changes, including when a node loses its join property: the node
then leaves the join, and its joined row is removed.

The join declaration describes a relationship between equal key values. It does
not make keys unique or repair inconsistent identifiers. Prefer explicit
relationship records when the relationship has its own properties or business
lifecycle.

The query plugin's settings never create connections; in Stockroom's batch,
`connect` does. DrasiLib's `Query` builder (Chapter 5) is different: its
inputs tell DrasiLib which edges to add. Chapter 5 adds input middleware, as
its own component or through the query's `middleware` and `inputs` settings.

#### Ask questions about time

Stockroom can wait until a product has remained below minimum for five seconds:

```sh
cargo run --locked -- sustained
```

Begin with quantity 8, lower it to 3, and save. Leave the file alone: after
five seconds the application prints
`sustained-low-stock: [{"quantity":3,"sku":"bolts"}]`. Restocking retracts
it. Try restocking before five seconds elapse; that short-lived shortage
does not become a sustained alert.

```cypher
MATCH (p:Product)
WHERE drasi.trueFor(p.quantity < p.minimum, duration({ seconds: 5 }))
RETURN p.sku AS sku, p.quantity AS quantity
```

The query schedules reevaluation. It does not need another inventory update
or a periodic application task to wake it.

**Alternative: other time functions.** For other conditions, `drasi.trueLater`
schedules a future condition; `drasi.trueNowOrLater` permits an immediate match
when appropriate; `drasi.trueUntil` supports expiry. These are distinct
policies, not alternative names for one timer. The
[heartbeat query examples](../../../shared-tests/src/use_cases/sensor_heartbeat/queries.rs)
show `drasi.trueLater` and `drasi.trueNowOrLater` in context, and the
[overdue-invoice examples](../../../shared-tests/src/use_cases/overdue_invoice/queries.rs)
show `drasi.trueUntil`.

Chapter 10 shows how a durable query saves a timer's result with the rest of
its state, so a restart neither loses nor repeats it.

#### Compare with previous and historical values

**Alternative.** `drasi.previousValue` and `drasi.previousDistinctValue` compare with preceding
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

An archive contains versions the query received. It does not import the source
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

First decide whether the reaction needs the current answer when it starts, and
when its work counts as done:

| The reaction needs | Use |
|---|---|
| Only future changes | A callback or channel reaction connected to the query (this chapter) |
| The current answer, then its changes | A reaction with a **snapshot input**, which receives its inputs' current rows each time it starts, then their changes ([Chapter 12](#recover-a-keyed-view-at-every-start)) |
| Work that must finish even after a crash | A reaction whose `DeliveryRunner` records each completed operation; an effect on another system also needs that system's confirmation ([Chapter 13](#13-complete-business-work)) |

The first Stockroom starts its reaction before sending file data, so its
live-only view sees the initial inserts. A reaction added later receives the
current answer only when it declares a snapshot input.

#### Use the application callback

For in-process reactions, the library already supplies an application reaction.
Run the lesson; the `callbacks` feature only compiles this Stockroom lesson,
and `ApplicationReaction` needs no drasi-lib feature:

```sh
cargo run --locked --features callbacks -- callback
```

Lower bolts to 3 and save. The callback prints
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

`ApplicationReaction::callback` reports `Handled` after the callback future
finishes. If the future returns an error, the graph treats it as a delivery
failure. `apply` fails when it can't decode a change, or when it receives a
snapshot (a query's whole answer, which a query sends when it is reset) or a
progress-only envelope: this live view applies changes only, and can't
rebuild itself from either. Calling again with the same envelope would fail
the same way, so the callback marks that error permanent with
`DeliveryFailure::permanent`; Chapter 12 shows a view that takes snapshots. Any other error, such as a
failed write to standard output, is transient: the graph keeps the change and
calls the callback again with the same envelope after a short delay. A callback
can therefore run more than once for one change. This one is safe to repeat
because each attempt starts from the published view and publishes only after
printing. Chapter 5 explains [delivery failures](#handle-delivery-failures) in
full.

`ApplicationReaction::channel` instead returns a bounded
`mpsc::Receiver<InputEnvelope>` for an application-owned receiving loop and reports
`Accepted` when the message enters that channel. Choose the channel when your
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

Run `cargo run --locked -- reorders` and change the quantity from 8 to 3,
then 2, then 8, saving each time. This mode prints a reorder message for each
change to the answer, followed by the view. Entering low stock creates a
reorder, a changed quantity revises it, and leaving low stock cancels it:

```text
reorder created: {"quantity":3,"sku":"bolts"}
low-stock: [{"quantity":3,"sku":"bolts"}]
reorder revised: {"quantity":3,"sku":"bolts"} -> {"quantity":2,"sku":"bolts"}
low-stock: [{"quantity":2,"sku":"bolts"}]
reorder cancelled: {"quantity":2,"sku":"bolts"}
low-stock: []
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

The query emits graph-change records: each result row is a node in the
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
reorder branch from earlier in this chapter and the audit branch of Chapter 5.
Rendering fails only when the change cannot be read, so `handle` marks that
failure permanent; a failed write stays transient and is retried, as in the
callback above.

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

Query result additions contain full result-node images. Query updates use
**Replace**, with a full new row and an optional before image; deletions carry
the row identity. Therefore this query-specific view can assign `after` directly.
It is **not** a general materializer for source patches: those must merge fields
and apply explicit property removals as described in Chapter 2.

Each operation carries a record image of a stated kind: `RecordImage::Full`
claims a complete image, `Patch` carries changes to known fields, and
`Partial` holds only the information available, without claiming
completeness. Null is a value, not a removal. Each change arrives as:

| Change | Operation | How a subscriber applies it |
|---|---|---|
| `SourceChange::Insert` | Added, with a full `after` image | Upsert the complete element |
| `SourceChange::Update` | Updated, in Patch mode | Set the supplied properties and remove the named ones; keep the other fields |
| `SourceChange::Replace` | Updated, in Replace mode with a full `after` | Replace the old image, dropping omitted properties |
| `SourceChange::Delete` | Deleted, with the record's reference | Remove by identity; a before image is optional |
| A query result update | Updated, in Replace mode with the full result row | Replace that row in a keyed view, as `ResultView` does |

If a subscriber applies a patch to an element it has never seen, the result
has only the patched properties; it isn't a complete element. A subscriber
applies the operations in one envelope together, but that doesn't prove they
came from one database transaction; Chapter 14 shows how a source marks a
complete transaction.

`ResultView`'s update methods are:

<!-- excerpt: stockroom/src/main.rs#view-methods -->
```rust
impl ResultView {
    fn apply(&mut self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        ensure!(
            !QueryChangeCodec::is_snapshot(envelope)
                && !QueryChangeCodec::is_progress_only(envelope),
            "this live view applies changes only, not a snapshot or progress-only envelope"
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
`RETURN` alias, the node's dataset and label, and its opaque identity; keep the
complete `RecordId` rather than parsing or rebuilding it.
`DecodedQueryRow` does not contain a query
ID or row kind; those belong to the envelope. `row_values_to_json` is useful for
a JSON presentation. Keep the typed values when business logic depends on
temporal types, element references, or distinctions a JSON projection cannot
adequately represent.

Each query output carries two numbers. The envelope's own sequence orders
delivery and can start again after a restart. `QueryChangeCodec::query_sequence`
is the query's count of the outputs it has published, not of products or
operations, and it stays the same when the query publishes saved output again.
Read it, and the envelope's other query metadata (`metadata`), instead of
inferring them from unrelated fields; Chapter 12 explains the rest.

#### Receive live output asynchronously

Run `cargo run --locked -- stream` and lower bolts to 3. For each query output
Stockroom prints its query sequence and number of operations, and it doesn't
print the view in this mode:

```text
stream sequence 1: 1 operations
```

The application is reading query envelopes asynchronously rather than polling
snapshots.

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

**Try it.** Add a regression test for two low-stock products, then restock one.
Assert that the view keeps only the low product and that `reorder_messages`
reports `reorder cancelled:` for the restocked one. The tests in `src/main.rs`
already have `inventory`, `save` and `expect_view` helpers.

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

Build plugin libraries from the same revision as the program that loads them:
the library interfaces and record encodings must agree. Return to your copied
Stockroom project and run:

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
product at quantity 3 and update it to 8, so the query adds the low-stock row
and then removes it.

Each SSE data message contains `output` (the alias, component and port of the
producing output), `sequence`, `publishedAt` (the reaction's own clock) and a
`changes` array. Each change states its `operation`, the row's `identity`, and
the images the record carries: the insert produces an `ADD` with `after`, and
the restock a `DELETE` with `before`. A changed row arrives as a `REPLACE` with
both `after` and `before`: to see one, copy `http-restock.json`, set the
copy's quantity to 2, and submit it before you restock. The same message shape
serves a source or any continuous model. Heartbeat frames only keep the
connection alive; they carry no inventory changes.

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
factories. Each factory has a **kind**, `<publisher>.<role>/<name>`, such as
the HTTP source's `drasi.source/http` and the SSE reaction's
`drasi.reaction/sse`, and Stockroom looks each one up by kind. A factory's
`specification` method validates configuration and supplies the component's
ports and schemas, and `ComponentBatchBuilder::component` adds the result to
the batch. Stockroom connects the source's graph-change output to the query,
then fans the query's output out to its local view and the SSE reaction;
[Chapter 19](#load-trusted-code-at-the-host) walks through this code.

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
ID and output port, the output's **incarnation** (a number that marks when
this run of the query started numbering its output), and the change's
sequence and position within its change set. A retried request carries the
same ID, so a receiver can recognize a repeat.

**Try it.** Lower the quantity to 3 again, and note the incarnation of the
addition the receiver prints, the long number in the middle. Leave the
quantity at 3, stop Stockroom with Ctrl-C, start it again with the same
command, and restock the product.
The query is an in-memory object, so the new process begins a new numbering of
its output. The deletion carries a higher incarnation, the time the new
numbering began, and a low sequence again. Here it is 2: this lesson adds the
webhook to the running instance after startup, and the file source sends the
saved quantity 3 as an ordinary insert, so the query published that row as
sequence 1 before the webhook connected. (A query's starting answer loaded
from a snapshot is not published; see
[Chain maintained outputs](#chain-maintained-outputs).)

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

   `error 3` is the plugin interface's status code for a failed call; the text
   after it is the plugin's own error. The end of the message comes from your
   operating system and varies. The graph also logs a warning for each failed
   attempt, with the delay before the next one.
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
destination accepts it. The graph decides only by the `DeliveryFailure` it
finds in the error chain. An error without one is retried in the same way,
with no attempt limit, even if it carries a `permanent`, `configuration` or
`authentication` kind (a `drasi_contracts::ClassifiedError`, Chapter 7); to
stop the retries, wrap the error in `DeliveryFailure::permanent`. Only the
failures that end the reaction's run, described below, fail it instead. While
the graph retries, the reaction stays `Running`, its health is `Degraded`, and
its observed failure is the latest error, marked retryable. The next
successful delivery clears it. Those are the states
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

Three errors from `handle` fail the reaction whatever their delivery class: a
panic, an interruption of the reaction's current **activation** (one run of
the component, from a successful `start` to its `stop`), and a `LifecycleError`
whose kind is not retried
([Chapter 7](#follow-an-object-from-creation-to-disposal)). After any of them
the reaction delivers nothing until it is started again.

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

The `Audit` component has a graph-change input and output. Its `transform` method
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
description, its descriptor and its lifecycle hooks. The two similar names
mean different things: the *descriptor* (`ComponentDescriptor`, Chapter 1) is
the component's ID and ports, fixed for its life, and the *description*
(`ComponentDescription`) holds its **relational facts**, the facts about how
it relates to the components it connects to, such as a reaction's
permanent-failure policy. `Audit` opens nothing and runs no work of its own,
so a macro writes its hooks:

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
output. This is composition within the same `DrasiLib`, not a nested
runtime.

The annotation is not a durable audit record. This component has volatile
sequence state and does not claim a recovery contract. A durable audit trail
needs storage and a defined completion boundary.

#### Use component roles deliberately

A graph component has one of five roles, the values of `ComponentRole`:

| Role | Processing contract |
|---|---|
| Source | `Source` produces envelopes |
| Continuous model | `ContinuousModel` receives an envelope and returns zero or more outputs |
| Reaction | `Reaction` accepts or handles input without data outputs |
| Service | `Service` runs an activity with no data ports |
| Bootstrap provider | `BootstrapProvider` serves snapshots on bootstrap outputs and has no data ports; see [Chapter 11](#connect-a-bootstrap-provider) |

A query is a continuous model that maintains results: its descriptor
carries the Continuous Query flag (`is_continuous_query()`), which is not
another role. All roles implement `Component` for their claims, description
and lifecycle. Several complete pipelines can coexist in one instance. A
pipeline can also contain no query at all: normalization, routing, and custom
calculations do not require inventing query text.

Connections must agree on the **complete schema descriptor**, including
version, encoding, and definition. Stockroom's sources, middleware, and queries publish
the standard graph-change schema, and a query's result rows are graph nodes,
so they can share graph-change inputs without format conversion.
Matching schemas is not always enough. Some envelopes carry more than data:
a query's scheduled-work notices, and the snapshot and progress messages that
recovery uses (Part III). A subscriber receives those only if it declares
that it accepts them.

| Subscriber | Accepted contract |
|---|---|
| Reaction | Standard graph changes from any source, continuous model or query bound to it; no query projection required |
| Query input | Graph-change data, plus the snapshot and source-transaction messages it is configured to take (Parts III and IV) |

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

An input **keys** delivery on a producer when it records, for each producer
identity, the last position it handled, so that it can recognize a repeat. A
keyed input requires an output identity of its producer; an unkeyed input
requires nothing. The capabilities that decide whether an edge can carry data
are:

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
`.requiring_on_inputs(descriptor, ...)` add one at every data port. Make a
claim with `Claim::component(capability)`, `Claim::output(capability, port)`,
`Claim::input(capability, port)`, `Claim::any_output(capability)`,
`Claim::any_input(capability)` or, for a resource slot,
`Claim::slot(capability, slot)`.

A **producer identity** names the stream an output publishes, so that a
subscriber can key what it has received on it. A durable identity, and the
positions within its stream, survive a restart; a volatile identity changes
each time the producer is constructed.

Each identity carries an **incarnation**: a number the graph assigns when an
output starts numbering, never the component. It is the start time in
microseconds since the Unix epoch, raised when needed so that it is higher
than any incarnation used before, including one a persistent channel the
output writes to has recorded. A producer that restarts with fresh numbering,
such as an in-memory continuous model after a process restart, begins a new
incarnation and numbers its changes from the start again; one rebuilt inside a
running host continues above the port's last sequence (Chapter 20). Subscribers order each producer's changes by
incarnation, then sequence, so a restarted producer's first change follows
everything its earlier incarnation sent. A lower incarnation from a running
producer means its clock went back, and its subscriber refuses the change
instead of reordering it. A durable output keeps its incarnation with its
data.

The file source and `Audit` claim no identity: they attach no producer
position to what they publish. A component that does, such as the middleware
model of [Normalize input with middleware](#normalize-input-with-middleware),
provides `outputIdentity(volatile)`, or `outputIdentity(durable)` when its
progress survives a restart. Queries provide identities that follow their
state store: an in-memory query's outputs are volatile and a RocksDB query's
outputs are durable (Chapter 10). A durable identity also provides the
volatile one, and requires the component to provide `persistence`.

The main rules the graph checks when it binds a data edge are these; the
reference lists [every connection rule](../../../docs/reference/capabilities.md#connection-rules),
including `startingState` and `atomicCommit`:

| The subscriber's input requires | The producer's output must provide |
|---|---|
| Nothing | Anything |
| `outputIdentity(volatile)` | A volatile or durable identity |
| `restartableOutput` | `restartableOutput`, or a connection that provides `persistence`: a persistent quality-of-service (QoS) channel, a journal that keeps what the producer sent (Chapter 12) |
| `exactlyOnceDelivery` | A durable identity, and `replay`, by the output itself or by a replaying pipe between them, over a lossless pipe |

The connection counts as well as the producer. A persistent query requires
`restartableOutput` of each producer it reads, because it resumes from the
input position it committed. An in-memory continuous model cannot provide it,
but its output can still feed a persistent query through a persistent QoS
channel: after a restart the query resumes from the channel, which kept what
the producer sent. A lossless pipe applies backpressure rather than dropping
an entry it accepted. A `broadcast` pipe, or a `qos` channel with
`retention: pruneOldest`, can drop one that the producer has already
confirmed, and no replay sends it again, so an exactly-once input behind one
is refused at the input's `pipe` setting, under rule M1.c: read the producer
through `bounded`, or `qos` with `retention: backpressure`, instead.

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

The message ends with a bracketed code, here `[M1.b]`, that names the
compatibility rule; [Compatibility rules](../../../docs/reference/errors.md#compatibility-rules)
lists them. Depending on timing, the failure reaches `start` first, and Stockroom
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
as the components it creates (Chapter 16). The reference lists
[every capability](../../../docs/reference/capabilities.md#the-capability-set);
the `Capability`, `Claim` and `ComponentDescription` rustdoc describes the
types.

#### Chain maintained outputs

With a first query that returns a `total` alias,
a second query can read it as:

```cypher
MATCH (r:Result)
RETURN r.total AS total
```

The batch connects `first/out` to `second/in` like any other edge. `Result`
is the default label of a result node; choose another with the `Query`
builder's `with_result_label`, or the query plugin's `result: {label: …}`
setting. The properties are the first query's `RETURN` aliases. When the first query's answer is corrected, the second query
updates too, even if the correction carries an older business time, because the
query stream is ordered by its producer's output sequence rather than by the
clock. Use one query with `WITH` when that is enough; chain when the maintained
intermediate answer is itself useful.

**Query output contains changes, not repeated full snapshots.** A subscriber
that attaches to a running producer chooses where its starting state comes
from:

| Situation | What happens |
|---|---|
| Both queries start empty, before any input | Connect the downstream query before sending changes; it sees every change |
| Add the downstream query after the upstream already has rows | The new query takes a snapshot of the upstream's answer and skips the changes the snapshot already covers |
| Follow only future changes | Decline the starting state for that input; the new query sees only later changes |

What a chained query does after a restart depends on whether it is
persistent; [Chapter 11](#choose-where-a-querys-initial-data-comes-from)
explains it.

A data edge carries its producer's starting state as well as its changes: a
subscriber that bootstraps asks the producer for its current contents over the
edge, then follows the changes after them. In an explicit `ComponentBatch`,
decline the starting state with
`.relationship_policy(edge, RelationshipPolicy { initial_state: Some(false), ..Default::default() })`;
in a graph definition, write `initialState: false` on the input. Or attach a
query-scoped bootstrap provider instead
([Chapter 11](#choose-where-a-querys-initial-data-comes-from)).

The query builder sets this up for you. Stockroom's `chain` lesson
adds a second query, `low-stock-count`, while `low-stock` is already running:

<!-- excerpt: stockroom/src/main.rs#late-query -->
```rust
async fn add_low_stock_count(
    core: &DrasiLib,
    bootstrap: bool,
) -> anyhow::Result<watch::Receiver<ResultView>> {
    // `add_continuous_model_with_handle` constructs queries with the instance's
    // registered query factory, and returns the new query's handle.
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

`add_continuous_model_with_handle`, the form of `add_continuous_model` that
also returns the new component's `ComponentHandle`, constructs a query from
the `Query` builder with the instance's registered query factory. `low-stock`
came in a component batch together with its own factory, so the instance has
no registered query factory yet; the lesson registers the query plugin's
factory first with `register_query_factory` (`DrasiLibBuilder::with_query_factory`
does the same before the instance is built, and a graph definition's
`FactoryRegistry` holds it instead, Chapter 9). `with_input_by_name` connects
`low-stock`'s output to the new query's input. With bootstrap enabled, that
data edge also carries `low-stock`'s starting state: the new query asks
`low-stock` for its current answer over it. `wait_started` returns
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

Without the starting state, the new query sees only changes made after it
subscribed. It counts the existing row when that row next changes, and never counts
a row that does not change.

This uses the same query implementation as `low-stock`; the builder only
assembles its inputs. `with_input_port_by_name(component, port)` selects an
explicit output. Without a port, resolution uses the factory's declared primary
output or its only output; several outputs without a primary are an error.
A graph definition (Chapter 9) writes the input as `inputs: [low-stock]`,
`inputs: [low-stock.out]` or `inputs: [{from: low-stock, port: out}]`; a
serialized `QueryConfig` writes `inputs: [{component: low-stock, port: out}]`.

With bootstrap enabled, `low-stock` sends its current answer with the
position of its latest output, while new changes already flow on the
connection. The new query skips the changes that answer already includes, so
it neither misses nor double-counts a row. Choose `enable_bootstrap(false)`
for future-only input.

For tests of queries declared this way, drasi-lib's `test-support` feature,
which the starter enables in its `[dev-dependencies]`, provides
`ContinuousModelTestControl`. Attach it before building with
`with_continuous_model_test_control_by_name`, passing a `ComponentName` and a
cloned control. After the query has applied your input, `advance_to` moves its
test clock forward and waits for due work and immediate output delivery;
`wake` checks due work without advancing time. This avoids wall-clock sleeps in
timer tests. It applies to queries that `add_continuous_model` declares and to
continuous models with Host-owned scheduled work, such as the Continuous
Scheduler ([Test controls](../../../docs/reference/test-controls.md) lists
which), and it doesn't wait for downstream business effects or change logical
event timestamps; the [query-control tests](../../tests/queries/query_test_control.rs)
show it.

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

`onError: fail` makes a change the step cannot process an error. For
`parseJson`, an insert or replacement without `payload` is such a change; an
update that leaves `payload` out passes unchanged, because it does not touch
the property. Stockroom's source replaces each changed product with its full
row, so every change it sends carries `payload`.

`middleware` declares named instances; `pipeline` selects them in execution
order. Declaring a middleware instance does not automatically run it. Each
entry's `kind` names a **middleware type**, such as `parseJson`; middleware
types are not factory kinds. Unknown types, duplicate names, and missing
pipeline entries are errors. The registry contains the implementations
enabled in the build.

The same normalization can run inside a query. With the `Query` builder,
declare each middleware instance with `with_middleware` and name an input's
pipeline with `with_input_pipeline_by_name(component, pipeline)`, or build the
input yourself and pass it to `with_input`:

<!-- illustration: source-pipeline -->
```rust
drasi_lib::config::QueryInputConfig::by_name(ComponentName::try_new("inventory")?)
    .with_pipeline(vec!["read-payload".into(), "quantity-at-root".into()])
```

In a graph definition, list the instances in the query's `middleware` setting
and the pipeline in the input's `config: {pipeline: […]}`. The query plugin
builds its registry from the same middleware implementations.

Use a separate continuous model when several downstream subscribers need the same
normalized stream. Use query-local middleware when normalization belongs to
that query's processing state. In either case, data connections still
determine which input reaches the query.

In a graph definition, the
[Continuous Middleware](../../../components/continuous-models/middleware/README.md)
plugin runs the same declared pipeline as its own component:
`drasi.continuous-model/middleware` transforms each change and keeps no state,
and `drasi.continuous-model/stateful-middleware` also keeps the transformed
current state. Both accept the stateless middleware types `decoder`, `map`,
`parseJson`, `promote` and `relabel`.

The input selector names the **immediate connected producer**, not the namespace
inside its records. The example above applies when `inventory/out` connects
directly to the query. After `inventory -> audit -> query`, select `audit` (and
its output port when needed), even though the records still name `inventory`.
The graph takes the producer from the connection, never from the records.
An input's `nodes` and `relations` name the labels the query reads from that
input; they don't filter the connection. To select data, use the query's
`MATCH` and `WHERE`, or a continuous model placed before the query.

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

Each middleware type has a corresponding `drasi-middleware` Cargo feature
(`parseJson` is `parse_json`).
`jq` uses system libjq; `bundled-jq` builds it.
Enable just the transformations the application uses.

`map` and `jq` are **event mappers**. Each rule looks only at the data in the
incoming event, keeps no memory of earlier input or output, and ignores an event
that makes no sense for it. A `Replace` maps to a `Replace` by default, and
`"op": "Replace"` can be configured.

An update that carries property removals can't in general be mapped without
knowing what came before, so an `update` rule skips it (and logs a debug
message) rather than failing; explicit rules that produce `Insert`, `Replace`
or `Delete` can still run. A missing selection or unmatched rule produces no
mapped event, while a malformed change or a failing configured expression is
still an error. A query's scheduled-work notices, such as `Future`, pass
through unmapped.

Use an event mapper for reshaping each event. If you need a *maintained*
derived dataset (retracting outputs that stop matching a filter, or re-keying
outputs), that is a different, stateful component: the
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
An update that leaves the selected array out keeps the old children: Unwind
merges the update into the previous parent before it selects. An update that
removes the array property, or a replacement without it, selects no children
and deletes the old ones. Later steps must preserve the identities and fields
needed for the next update.

`MiddlewareModel::new` keeps its state in memory. Its `new_durable`
constructor uses `DurableMiddlewareOptions` and an atomic persistent state store
to save prior elements, input progress, and output together. Durable outgoing
connections are required. A recoverable pipeline needs durable processing
state in the continuous model as well as retained input and output.

The [middleware guide](../../../docs/reference/middleware-model.md) and
[middleware configurations](../../../middleware/README.md) provide larger
mapping examples and exact options.

In a factory's kind, `<publisher>.<role>/<name>`, the role is the job the
component performs in the graph and the kind selects its implementation:
`drasi.continuous-model/arithmetic`, for example, names Drasi's Continuous
Arithmetic.
Stockroom's own plugins use `stockroom` as their publisher in Part V.

Some calculations are packaged as continuous model plugins instead. Each
reads and writes standard graph changes, so any source or query can feed it,
and each is configured like the HTTP and SSE plugins earlier in this chapter:

| Continuous model | Kind | Maintains |
|---|---|---|
| [Continuous Arithmetic](../../../components/continuous-models/arithmetic/README.md) | `drasi.continuous-model/arithmetic` | A calculated value, `(value + add) * multiply`, for each input record |
| [Continuous Policy](../../../components/continuous-models/policy/README.md) | `drasi.continuous-model/policy` | One decision record per input element, evaluated by your Rego policy |
| [Continuous Optimizer](../../../components/continuous-models/optimizer/README.md) | `drasi.continuous-model/optimizer` | Solution, status and scenario rows of a linear or mixed-integer model, re-solved when its input data changes |
| [Continuous Geometry](../../../components/continuous-models/geometry/README.md) | `drasi.continuous-model/geometry` | One relation record for each pair of shapes that satisfies a configured spatial relation |
| [Continuous View](../../../components/continuous-models/view/README.md) | `drasi.continuous-model/view` | A retractable projection of its input, described above |
| [Continuous Scheduler](../../../components/continuous-models/scheduler/README.md) | `drasi.continuous-model/scheduler` | A fire record each time a schedule node's cron, one-time or delay schedule falls due in its time zone, and a status record per schedule |

Use a query when the calculation is a pattern over graph data, and one of
these when it is a decision, a model or a geometric relation over the current
records, or work that must happen at a time of day.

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

For time-driven work, return a `WakeupSource` from `wakeup_source()` and
implement `on_wakeup`. The source's `wait` completes, without spinning, when
scheduled work may be due, and `has_pending` reports whether any is
scheduled; the graph then calls `on_wakeup`. (A graph whose sources end uses
`has_pending` to know it is finished.) Persist both schedules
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
delivery without adding another execution engine. Schemas, claims and
descriptions keep boundaries explicit, and the graph checks every connection against them
before data flows. Reactions classify delivery failures, so an outage is retried
and a rejected change stops the pipeline deliberately. Continuations and
wakeups let components do bounded work. Next, choose how connected components
share capacity and ordering.

### 6. Control flow, ordering, and memory

Stockroom works while every component is fast. Now consider a burst of
inventory updates, a quiet catalog, or an alert reaction that slows down.
Queue and ordering choices determine what the application does under those
conditions. At the end of this chapter you will be able to size Stockroom's
pipes and choose a transport and ordering policy, and you will have run a
merge that orders two sources by time.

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
product edits in each run, and check that the final answer is the same: a
larger capacity absorbs a burst, it doesn't make the query evaluate faster.
Chapter 8's queue metrics (`drasi.queue.depth`) show which buffers fill.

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
| Pipe queue | Envelopes the next component hasn't received | The next component receiving them |
| Query outbox (`outboxCapacity`, Chapter 1) | The query's recent outputs | The query, once every subscriber has them |
| Journal (Chapter 12) | Output its subscribers haven't handled | Each subscriber handling it |

A queue slot becoming available is not evidence that business work completed.

#### Select a transport policy

Use `BoundedPipeConfig` for lossless in-memory FIFO and backpressure.
Use `BroadcastPipeConfig` only when its lag policy fits the subscriber. Despite
its name, a broadcast pipe feeds one subscriber, and when it is full it drops
the oldest envelope: `Report` then fails visibly, and `SkipWithNotification`
reports the skipped data and continues. A disposable dashboard can accept a rebuild after lag;
a replenishment order processor usually cannot.

`RetainedPipe` retains unacknowledged work through a supplied store.
`QosChannel` shares one journal among named subscribers with separate cursors.
Their persistence and recovery choices are developed in Chapter 12.
Retention under `Backpressure` preserves outstanding obligations; `PruneOldest`
deliberately trades them away.

A port can state the pipe capabilities it needs, as the `PipeRequirements`
in the fourth argument of `PortDescriptor::new`, and a batch can state them
for the whole graph with `ComponentBatchBuilder::requirements`. A pipe that
lacks one is refused: an in-memory pipe, for example, refuses
`PipeCapability::DurableAcceptance`, which means that an envelope the pipe
has accepted survives a crash.

Components linked into your program (not plugins) can bring their own
transport by implementing `drasi_lib::graph::PipeProvider`, which returns a
sender, a receiver and a `PipeControl` (`close`, `cancel`, `is_idle`). Its
rustdoc lists the rules an implementation must follow.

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

Ranked and broadcast pipes remain count-bounded. A persistent journal can also
bound its stored bytes and its cache
([journal limits](../../../docs/reference/pipe-qos.md#optional-journal-resource-limits);
Chapter 12 introduces the journal).

#### Decide what "ordered" means

FIFO orders a producer's emissions by sequence. With several inputs, the
default `InputMergePolicy::Arrival` processes available work without imposing
a global source-time order.

`InputMergePolicy::EventTimeAcrossStreams` compares available stream heads.
It preserves each stream's order and does not wait for unseen input from a
quiet producer. Set it per component with
`.input_merge(query_id, InputMergePolicy::EventTimeAcrossStreams)` on the
batch. `RankedInputPipeConfig` additionally uses a shared ranked queue and
declared source ranks; it is not a switch that makes unrelated queues one
globally ordered stream.

Each event also states how a receiving query treats stale changes
(`SystemMetadata::ordering`). Source data uses `ChangeOrdering::EventTime`: a
change older than the element's accepted time is skipped. A query's own output is
published with `ChangeOrdering::ProducerSequence`, so a downstream query follows
the producing query's validated output order and still applies a correction that
carries an older business time. A query's scheduled-work notices travel as a
control in the envelope, not as records. The producing component sets the
ordering; you choose only what to connect.

Neither merge policy can move a late event ahead of work already evaluated.
For a bounded reorder window by source time, add the source-time merge below.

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

<!-- excerpt: stockroom/src/main.rs#time-merge -->
```rust
/// Releases inventory and catalog changes in source-change time order: it
/// holds each change until both sources have moved two seconds past it, or
/// for at most five seconds.
fn source_time_merge() -> anyhow::Result<SourceTimeMergeModel> {
    SourceTimeMergeModel::new(
        SourceTimeMergeDefinition {
            graph_id: ComponentBatch::GRAPH_ID.into(),
            id: component_id(771),
            sources: vec![StreamId::try_new("inventory/out")?, StreamId::try_new("catalog/out")?],
            output_stream: StreamId::try_new("merge/out")?,
            late_output_stream: None,
            reorder_window_ms: 2_000,
            max_wait_ms: 5_000,
            idle_timeout_ms: Some(10_000),
            max_buffered_events: std::num::NonZeroUsize::new(256).expect("positive capacity"),
            max_buffered_bytes: std::num::NonZeroUsize::new(1024 * 1024)
                .expect("positive capacity"),
            late_policy: LateEventPolicy::FailAndRetain,
        },
        GraphChangeCodec::schema(),
    )
}
```

Stockroom's `merge` lesson connects both sources to the merger's `in` port,
binds `merge/out`, and connects it to the join query of Chapter 3. Every input
needs `SystemMetadata::timestamp()` containing its source-change time; the
element's `effective_from` is not a substitute. Stockroom's `FileSource`
passes the time it read the file to `GraphChangeCodec::encode_change`
(Chapter 2).

**Try it.** Run the lesson with the original files:

```sh
cargo run --locked -- merge
```

Lower bolts to 3 and save. The joined row appears about five seconds later,
not at once:

```text
warehouse-alerts: [{"quantity":3,"sku":"bolts","warehouse":"West warehouse"}]
```

The merger held the change. Catalog has sent nothing newer, so the merger
can't know that no earlier catalog change is still coming until the change's
`max_wait_ms` of five seconds has passed. A merge buys order across sources
with latency; restore the file when you finish.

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
| 0 | inventory time 10,000 | Hold: inventory's cutoff is 8,000, and catalog has not been observed |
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

An input older than the emitted time frontier is late. `FailAndRetain` holds it
and reports a typed error; `Route` sends it to an explicitly connected `late`
output; `Discard` explicitly drops it and reports that choice. Routing late data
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

Each component runs in its own graph-owned Tokio task, and the work of one
component is serialized. On a multi-threaded executor, components can use
different workers; on a current-thread executor, they interleave but can't
use several cores at once.

Components that share a state store wait for each other's commits, and graph
shape and slow subscribers also limit parallelism.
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
know when it is usable, stop without abandoning work it still owns, and
distinguish an idle source from a damaged component. In this chapter an
**owner** is the object that must finish a resource's cleanup: the instance
for its graph, and the graph for its components and the resources it owns.
Keep the owner until that cleanup is confirmed. At the end of this chapter you
will know what each lifecycle call does to Stockroom's components and how to
start and stop them cleanly.

#### Follow an object from creation to disposal

A component definition is a recipe; a constructed Rust object is one instance
of that recipe. Drasi accepts the definition and assigns its ID before any
factory runs. It then constructs the object, reads its claims and
description, binds the resources declared for it, checks each connected edge
against the claims at both ends ([Chapter 5](#declare-what-a-component-guarantees)),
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
  initializes that object again. Trying again needs a new object: after fixing
  the cause, `reconcile_desired_state` builds a factory-created component again
  ([Chapter 17](#accept-a-revision-then-reconcile-it)), and a terminal failure
  needs a corrected definition first. An object you supplied directly stays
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
| `StopContext::mode()` | `StopMode::Drain` for a requested stop, a shutdown or an update: finish in-flight work, then join workers. `StopMode::Abort` when the object has been quarantined, for example after it panicked: cancel promptly, then join |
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

`DrasiLib::remove_component` removes any source, continuous model (queries
included) or reaction by ID and waits until it has stopped and everything it
holds is erased. Bootstrap providers and services are removed only through a
definition. It refuses to remove a component that other components depend on. Set
`expected_revision` to reject the removal if the configuration has changed, and
reuse the same `request_id` to retry safely: a repeated request returns the
original receipt.

An erasing `dispose` deletes only state that this component saved itself, and
must be safe to repeat because a failed attempt is retried.

Hooks return `anyhow::Result<()>`, and drasi-lib classifies an error by its own
rules. A panic or an interruption anywhere in the error's chain is terminal.
Otherwise the outermost cause it recognizes decides: an explicit kind, from a
`LifecycleError` or a `drasi_contracts::ClassifiedError`, or one of its rules for
graph, pipe, index, query and I/O errors. An I/O error a retry can outlast
(`std::io::ErrorKind` `Interrupted`, `WouldBlock`, `TimedOut`,
`ConnectionRefused`, `ConnectionReset`, `ConnectionAborted`, `NotConnected`,
`BrokenPipe` or `AddrInUse`) is retryable, and any other error, a plain message
included, is a terminal failure of that operation. Return
`Err(LifecycleError::retryable(error).into())` when you know that retrying
could succeed. The [failure kinds](../../../docs/reference/errors.md#failure-kinds) reference lists every
rule.

Errors from processing methods follow the same classification, with one
exception. An error from a source's `next` or a continuous model's `transform` fails
the component. An error from a reaction's `handle` is a delivery failure instead:
by its `DeliveryFailure` class the graph retries the input or applies the
reaction's permanent-failure policy, and only a panic, an interruption or a
`LifecycleError` of a kind that is not retried fails the reaction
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
its own. A component with only some lifecycle work lists the hooks that have
none, as in `passive_component_lifecycle!(start, pause, resume, stop, dispose)`,
and writes the others. Chapter 13 shows the hooks of a component with saved
state.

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

Chapter 8's Try it saves invalid JSON while Stockroom runs and shows the
warning. Here, give two products the same SKU while Stockroom is stopped, and
start it. Initialization fails, and Stockroom stops instead of reporting
readiness:

```text
Starting Stockroom for low-stock. Press Ctrl-C to stop.
Stockroom: start Stockroom: components: 00000000-0000-0000-0000-0000000002f6: duplicate record key: bolts
```

An invalid file at startup stops Stockroom, while a bad save during a run is
only a warning. Remove the duplicate before you go on.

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
reaction waits for. A waiting component starts by itself once its dependency
is usable. It stays stopped only if you turned off its automatic start or
stopped it yourself; supplying the dependency changes neither.

The graph retries by itself only a reaction's failed deliveries (Chapter 5).
A component that failed stays failed until you retry it: start it again with
`ComponentHandle::start`, or by name with calls such as
`start_source_by_name`, or call `reconcile_desired_state`, which retries every
component whose recorded failure is retryable
([Chapter 17](#accept-a-revision-then-reconcile-it)). Don't treat every unready
component as a failed one.

An empty graph and an unconnected declaration are valid starting points.
A connected output without its required stream binding is not: that connection
is rejected before processing starts. A successful `DrasiLib::start()` does not
mean every declared component is running; wait on the particular component you
need. The instance remains available for management while dependencies are
missing after `start()` returns.

**Try it.** In your copied `main.rs`, find the default edge list in
`build_application` and temporarily remove `(inventory_id, query_component_id.clone())`,
leaving `(query_component_id.clone(), alerts_component_id)`. Run `cargo run --locked`. The graph declaration and
instance start are accepted, and every component starts: an unconnected output
is a valid declaration, not a wait. Stockroom reports `Ready. Watching inventory.json`,
but saving a low quantity prints no alert, because no query reads inventory.
Readiness did not prove that data flows. Restore the edge (or add it to the
saved configuration later with `apply_desired_state`, Chapter 17), rerun, and
confirm that the alert returns. A relationship whose peer component is not declared yet is a
named wait: its endpoint waits for `connection for '<component>:<port>'`.

A failed definition remains inspectable. A retryable failure, such as an
unavailable resource, can be retried as above once its cause is repaired; a
terminal validation failure needs a corrected definition. An instance can contain a running query, a failed
reaction, and an unbound edge at the same time. Inspect per-component outcomes,
not just whether a graph handle exists.

Observed state separates realization, lifecycle, health, binding, and
availability. Running is not the same as healthy; a healthy source can be idle;
an exhausted finite source is not an unavailable listening source.

#### Read a readiness observation

Follow the missing-edge exercise through its distinct boundaries:

| Observation / wait | What is established | What is not established |
|---|---|---|
| `wait_created` | The graph has built this generation's object | A connection, running worker or loaded query |
| `wait_started` | That generation completed activation | Continuing health, queue drain, or business completion |
| `QueryReadiness::wait_ready` (Stockroom's helper over the query's `wait_started`) | The query completed recovery or bootstrap and started | All pending input, output handoffs or subscriber work completed |
| Business-state predicate with a deadline | The particular answer/state the application awaited | Completion of unrelated inputs, other branches or timers |

In the exercise, the inventory object is realized and started while its output
has no connection. Inspect the running topology and each component's **binding**
instead of diagnosing an unhealthy file parser. After repair it may be started
and available but idle because there is no edit to emit. During startup, inspect:

| Dimension | Question to ask | Where it is observed |
|---|---|---|
| Realization | Was this definition constructed, or is construction deferred/failed? | `ObservedComponent::realization` |
| Lifecycle | Is this constructed object stopped, activating, running or stopping? | `ObservedComponent::lifecycle` |
| Health | Is it healthy, degraded or unavailable, and what failure is recorded? | `ObservedComponent::health` and `failure` |
| Binding | Are required resources, streams and connections present, and did each edge pass its compatibility check? | `ObservedComponent::waiting_for`, and each edge's `ObservedRelationship::binding` |
| Availability | Can data flow on each connection now? | Each edge's `ObservedRelationship::availability` |

Two cases show why these are separate. A reaction retrying a delivery is Running
with Degraded health and a retryable failure; it has not failed. An edge that
fails its compatibility check has binding state `Failed`, and its subscriber fails
with a terminal error that names the guarantee its input needs.

Use `inspect_inventory` / `inspect_graph` and the named
component's dependency waits to answer those questions; Chapter 8 covers retained
observation history. This function prints the answers for every component and
connection of the graph's latest publication:

<!-- illustration: print-graph -->
```rust
fn print_graph(core: &DrasiLib) -> anyhow::Result<()> {
    let inspection = core.inspect_graph()?.snapshot();
    for (id, component) in &inspection.observed.components {
        println!(
            "{id}: {:?}, {:?}, waiting for {:?}",
            component.lifecycle,
            component.health,
            component.waiting_reason(),
        );
    }
    for (edge, connection) in &inspection.observed.relationships {
        println!("{edge:?}: {:?}, {:?}", connection.binding, connection.availability);
    }
    Ok(())
}
``` Query readiness can coexist with pending input, so continue
using the result predicate rather than assuming the ready flag means “caught up.”

#### Use readiness and control relationships

A component needing explicit readiness opts into
`requires_readiness_confirmation`. Its `bind_control` method receives a
generation-bound `ComponentControl`; it calls `ready` only after the required
initialization is complete.

`require_downstream_ready` can hold upstream activation until required
subscribers confirm readiness. In a graph definition, the same choice is the
component's `waitForSubscribers: true`: before it starts, the component waits
until every component it connects to is ready. Await that explicit boundary
before sending input.

Control notifications communicate with authorized immediate neighbors through
`notify_downstream`, `notify_upstream`, or `notify_neighbor`. `Ready` and
`NotReady` describe readiness; `Available` and `Unavailable` describe
availability.
A `ControlHandler` receives peer notifications independently of the
component's data operations.

Custom notifications can carry small configuration-independent signals, such
as "catalog refreshed." They are bounded control messages, not a bulk-data
transport or durable work queue. Replacement invalidates old generations and
connections. A handler may be cancelled when its connection becomes invalid;
that cannot undo an external action already performed.

#### Choose the right stop operation

| Operation | Purpose |
|---|---|
| `GraphControl::quiesce_components(revision, selection)` | Park processing at safe boundaries while keeping the objects; a paused component is observed as `Quiesced` |
| `ComponentHandle::stop` or `DrasiLib::stop` | Stop processing and keep the initialized objects for a later start |
| `DrasiLib::shutdown` | Stop and dispose every object with `DisposeReason::Shutdown`, preserving saved state; this instance cannot restart |
| Remove a component from the desired definition, or `remove_source_by_name(name)`, `remove_continuous_model_by_name(name)`, `remove_reaction_by_name(name)` or `remove_component` | Stop the component, then dispose it with `StateIntent::Erase` so that everything it holds is deleted |

The graph never restarts a component you stopped. A component whose producer
you stopped waits: its start reports `Blocked`, and it starts when you start
the producer. Bound those starts with a readiness deadline.

Quiescing drains the selected components' work to a safe boundary; input still
queued for other components stays where it is, and it doesn't prove that every
message or external effect completed.

A graceful stop first finishes the work the graph has already accepted. If it
times out, it reports unfinished work. That doesn't mean a write rolled back,
and it doesn't make it safe to open the same storage from another instance.
Cancelling the call that waits for a stop doesn't cancel the stop itself.
A source that serves its own endpoint, such as the SQLite source of Chapter 10,
closes new requests when it stops and finishes the ones it already accepted.

Saved state is deleted only by the explicit removal calls above and by an
update that resets the component; stopping, pausing, replacing an object to
keep its data, or shutting down never deletes it. A configuration
change that removes a component also has recovery obligations that need
separate consideration in Chapter 18.

#### Name resource owners before sharing them

A **resource** is a service a component uses, such as a state store, a
query-scoped bootstrap provider
([Chapter 11](#choose-where-a-querys-initial-data-comes-from)) or a retained
journal. A `ResourceSpecification` declares its
ID, purpose and ownership. A `ResourceHandle` is the typed service itself.
Declaring `ResourcePurpose::StateStore` does not open a database.

The purpose describes what the service is to its user: `StateStore` is the
store itself, while `State` is state kept in that store. This differs from a
resource's role: `ResourceRole` identifies a state store, secret store or
identity provider declared in a definition. Stockroom's query uses a state
store resource and the graph builds processing-state services over it.

| Assembly step | Who | Responsibility |
|---|---|---|
| Declare | Application | Name the service and its purpose, lifetime and dependencies |
| Provide or construct | Application, or the graph through a declared constructor | Supply the handle |
| Resolve | Graph | Pass only declared handles of the required type and number to the component that uses them |
| Clean up | Graph, for graph-owned resources | Stop users before releasing their prerequisites; keep ownership after incomplete cleanup |

`ResourceOwnership::Graph` makes the resource's cleanup part of graph lifecycle.
Borrowed ownership leaves that lifetime with the outer application. A borrowed
user cannot keep a graph-owned prerequisite alive after its graph is disposed.

Data connections are not resource dependencies. A resource that needs
another declares it with `ComponentBatchBuilder::resource_dependency`: a
shared-storage journal (Chapter 14), for example, depends on its storage
group, so the graph constructs the group first and releases it only after
every journal using it has finished its cleanup. Chapter 16 adds factory
requirements and saved recipes to this ownership model.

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
contain a process abort, a memory fault in unsafe code, or synchronous code that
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
This chapter then sets up logging, explains how a host exports traces and
metrics, and shows how to measure progress. At the end of this chapter you
will be able to find where Stockroom stopped and read its logs, and you will
know how a host exports its traces and metrics.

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
| `create new key file ...: File exists` (Chapter 25) | Key generation | Keep the existing key or choose another output path |
| `query configuration changed; explicit reset/rebootstrap is required` (Chapter 10) | Persistent query identity | Keep the saved state and choose an explicit reset |
| `live result stream closed or lagged; rebuild the view` (Chapter 4) | Volatile live stream | Rebuild the view from a fresh snapshot instead of continuing after the gap |
| `Saved reorders unavailable: enumeration index missing or stale` (Chapter 13) | Saved reorder format | Keep the per-record state; listing every saved reorder needs a matching enumeration entry |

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
shuts down and exits. Dependency waits, and alerts that the persistence lesson (Chapter 12)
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

Distinguish three snapshots:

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
query can watch the application's own structure. Create it from a
`GraphInspector`, or declare it with its standard kind,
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
`RUST_LOG` sets another filter. The history it keeps for each component also
holds information messages, so that Stockroom can show what its services
report ([Chapter 24](#run-a-service-beside-the-graph)). An application that
owns the subscriber:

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

    // What stderr shows, and what each component's log history keeps. By
    // default stderr shows warnings and errors, and the histories also keep
    // information messages, such as a service's reports.
    let (shown, kept) = match std::env::var("RUST_LOG") {
        Ok(value) => (value.clone(), value),
        Err(std::env::VarError::NotPresent) => ("warn".to_owned(), "info".to_owned()),
        Err(error) => return Err(error.into()),
    };
    let filter = EnvFilter::try_new(shown)?;
    let logging = ComponentLogRuntime::new(LogPolicy::new(&kept)?)?;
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

`LogPolicy` is the history's filter, separate from the filters of the layers
that write output: here `kept`, which is `info` unless `RUST_LOG` sets one
filter for both. `run_cli` calls `init_tracing` once, before any component is
constructed. The `HOST_LOGGING` static keeps the runtime so that the
`component_logging()` helper can pass it to every builder: this is the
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
messages that pass the runtime's filter, which in Stockroom means information
messages and above unless you change `RUST_LOG`. What a plugin's component
logs while it works goes only there, not to the subscriber's output, so an
application that shows it reads the history, as Stockroom does for its
services. The history is kept in memory for diagnosis; it is not an audit
log.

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

Drasi Server, which hosts DrasiLib instances from a configuration file, sets
up telemetry for every instance it runs from one startup-only `telemetry`
section; the Server
[telemetry reference](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/docs/telemetry-configuration.md)
covers its settings, metric names and exporters.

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
[telemetry reference](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/docs/telemetry-configuration.md).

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
`ComponentDescriptor::with_plugin_identity` records which plugin package (its
ID and version) provided a component supplied already built, and
`with_continuous_query` marks a continuous
model as a Continuous Query. A plugin that implements a query sets
`Capabilities::continuous_query` to `true`; Stockroom's reorder-priority model
(Chapter 22) leaves it false because it computes without a query language.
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
while the source waits for data. A source without schema support reports none;
[Chapter 20](#publish-the-feeds-data-schema) publishes one from a source plugin.
A failed read, or a read of a removed source, returns an error, and a schema
read from one generation never describes its replacement.

Configuration snapshots can contain secret values even when topology
inspection is safe to expose. Protect administrative endpoints, configuration
exports, logs, and key material according to what they contain. An identity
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
**kind** that selects the registered factory that builds it, its settings and what it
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

`builder` configures the builder with the factories, and `build` adds the
definition and builds the instance; `with_views` supplies the application
reactions of [Chapter 12](#recover-a-keyed-view-at-every-start), for a
definition that declares them. `stockroom` is Stockroom's own plugin, which
Part V writes; until then, read it as one more linked plugin:

<!-- excerpt: stockroom/src/connect.rs#connect-builder -->
```rust
fn builder(stockroom: Arc<PluginLibrary>) -> anyhow::Result<drasi_lib::DrasiLibBuilder> {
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
        .with_predictable_component_ids(true))
}

async fn build(
    definition: GraphDefinition,
    stockroom: Arc<PluginLibrary>,
) -> anyhow::Result<DrasiLib> {
    let builder = with_views(builder(stockroom)?, &definition);
    Ok(builder.with_definition(definition).build().await?)
}
```

`provider_plugins` collects the plugins that supply resources rather than
components: state stores, secret stores and identity providers. A provider
registry, passed with `with_provider_registry`, lets a definition name those
resources by kind; [Chapter 24](#24-write-services-and-providers) writes a
plugin of each role.
`with_management_resources` supplies the standard resources a definition can
use, such as the in-memory store that holds the query's state. The Host SDK's
`HostManagementResources` provides them, built by `resources(&plugins)` from
the same plugins.

`with_predictable_component_ids(true)` is there for the source. The PostgreSQL
source keeps a replication slot in the database, named from its component ID,
so its ID must be the same in every run, and DrasiLib refuses the definition
when it cannot be. A predictable ID is derived from the instance ID, the
component's name, its kind, the settings its state depends on, its producers'
IDs and the stores it is bound to, so the source finds its slot again after a
restart.
[Let the library assign component identities](#let-the-library-assign-component-identities)
covers the choice in full.

**Alternative: write the components in code.** The builder accepts the same
entries in Rust. `with_source`, `with_continuous_model` and `with_reaction` each
add one entry to the definition the instance is seeded from, and the builder's
`build` checks these entries with the rest of the definition and refuses any that is invalid. `Entry::kind`
writes an entry for any kind:

<!-- illustration: builder-entries -->
```rust
use drasi_lib::Entry;

let builder = DrasiLib::builder().with_reaction(
    "webhook",
    Entry::kind("drasi.reaction/http")
        .input("low-stock")
        .config(serde_json::json!({"url": "http://127.0.0.1:9082/reorders"})),
);
```

A plugin can also publish a settings struct for each of its kinds, generated
from the kind's configuration schema, so that the compiler checks the setting
names and types; [Chapter 20](#generate-settings-structs-for-the-plugins-kinds)
generates them for Stockroom's plugin. `with_plugins(&registry)` takes any
`PluginSet`, such as the Host SDK's `PluginRegistry`, by reference, and
supplies its component factories, provider registry, management resources and
query factory in one call, wherever the matching `with_*` method is not
called.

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
you keep, remove the source while Stockroom runs (`remove_source_by_name`, or
remove it from the definition with `apply_definition`, Chapter 17): every
removal erases what a component owns, so the source drops its slot
([Follow an object from creation to disposal](#follow-an-object-from-creation-to-disposal)).
Deleting the entry and running again doesn't drop it. The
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

**Alternative: follow Kubernetes resources.** The
[Kubernetes exercise](../../../examples/lib/kubernetes-getting-started/README.md)
connects the Kubernetes source to a Continuous Query, a log Reaction and a
browser dashboard. Create a labelled ConfigMap, change its data, then delete
it and observe each result. The source-owned current-view snapshot includes
objects that already exist and initializes late subscribers before live
changes. Its view and output identity are volatile; this does not provide
durable replay or a transactional snapshot across Kubernetes kinds.
The exercise documents Core's bounded bootstrap-window limit for large
initial selections.

#### Test a definition without a database

A definition can be checked without the systems it names. Building the
instance compiles the definition against the registered factories and checks
every setting, without connecting to anything. The starter's tests build every
definition the book runs this way, and run `connect.yaml` with the database
source replaced by an application source and the webhook pointed at a local
receiver:

```sh
cargo test --locked --features plugins connect::tests::http_reaction_delivers_to_a_local_receiver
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

This part makes Stockroom survive a restart without losing or repeating a
reorder. Chapter 10 runs the persistent Stockroom: it keeps inventory in
SQLite, its query state in RocksDB and its reorders in its own store, and it
checks at every start that its path keeps the guarantee it states. Each of the
next four chapters takes one part of that program and gives you an exercise
that shows it working: the snapshot a new query starts from (Chapter 11), the
journal that keeps alerts until they are handled (Chapter 12), the reaction's
own record of finished work (Chapter 13) and SQLite transactions (Chapter 14).
Chapter 15 crashes the whole path and checks that nothing is lost. The same
`inventory.json` remains your input. An application that can rebuild
everything it needs from its inputs at every start doesn't need this part.

### 10. Make query state durable

Stockroom can rebuild its current inventory from the file, but that does not
restore query history, scheduled work, or unfinished alerts. At the end of
this chapter Stockroom will keep its query state in RocksDB, reopen it after a
restart, and check at every start that its path meets the recovery
requirement it states.

The persistent lesson calls its instance `INSTANCE` (`"stockroom-persistent"`,
in `persistence.rs`) and its graph `GRAPH` (`ComponentBatch::GRAPH_ID`, in
`main.rs`). Saved state is keyed by these two names and by component IDs, so
keep all of them unchanged whenever you reopen a state directory. The memory
and managed lessons use instance IDs of their own.

#### Run the complete restartable path

Restore the original product at quantity 8. From your copied project, run:

```sh
cargo run --locked --features persistence -- --state ./state/stockroom
```

This feature builds SQLite and RocksDB and needs the C/C++ build tools listed
in Chapter 1. The first build is longer; later runs reuse it.
Stockroom reports what it restored and then waits:

```text
Starting persistent Stockroom in ./state/stockroom.
Recovery requirement for alerts: met across 3 components.
Saved reorders: []
No pending alerts in the output journal at open.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
```

The second line is the check of
[State a failure boundary](#state-a-failure-boundary). Change quantity to 3
and save. The query's low-stock row reaches the alert reaction, which saves it
as a reorder:

```text
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3}]
```

Use Ctrl-C. While Stockroom is stopped, restock the product to 8 and save.
Then run the **same command with the same directory** again:

```text
Starting persistent Stockroom in ./state/stockroom.
Recovery requirement for alerts: met across 3 components.
Saved reorders: [{"sku":"bolts","quantity":3}]
No pending alerts in the output journal at open.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
Saved reorder changes through query sequence 2.
Saved reorders: []
```

Stockroom reopened its saved state. The reaction reports the reorder it saved
before the restart, and the outgoing journal has no alerts waiting, so
Stockroom waits for edits. The file synchronization step then compares the
file with the saved database rows and submits the changed quantity. The query
still holds the low-stock row from before the restart, so it retracts it, and
the reaction removes the reorder. Chapter 1's in-memory query starts empty at
every start, so the same restock would print nothing at all.

**Stopping.** If you press Ctrl-C while Stockroom is applying an edit,
Stockroom lets the write it already sent finish, stops the source and the query
at a safe point, and then shuts down; a clean stop prints nothing more. If the
cleanup fails or takes longer than 10 seconds, Stockroom prints the error.
Don't start another Stockroom on the same directory until the first has
exited.

The implementation is [persistence.rs](stockroom/src/persistence.rs):

```mermaid
flowchart LR
    File["inventory.json"] --> Sync["Apply changed products through the SQL endpoint"]
    Sync --> SQLite["SQLite source plugin and transaction journal"]
    SQLite --> Query["Query, checkpoints and outbox"]
    Query --> Journal["Persistent QoS output"]
    Journal --> Reorder["Transactional reorder state and completion"]
```

- **Apply changed products**: Stockroom reads `inventory.json` and writes the
  products that changed to SQLite through the source's SQL endpoint (this
  chapter).
- **SQLite source plugin and transaction journal**: the source captures each
  committed SQLite transaction and keeps it in its own database until the
  query has committed it, so it can send it again after a restart (this
  chapter and Chapter 14).
- **Query, checkpoints and outbox**: the query keeps its indexes, the input
  position it has committed (its checkpoint) and the output it has not yet
  handed over (its outbox) in RocksDB, and commits them together (this
  chapter).
- **Persistent QoS output**: a persistent quality-of-service (QoS) channel, a
  journal that keeps each alert until the reaction has handled it
  (Chapter 12).
- **Transactional reorder state and completion**: the reaction saves each
  reorder and its record of the finished alert in one transaction
  (Chapter 13).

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
    .get_by_name(
        drasi_source_sqlite::SQLITE_REPLAY_TRANSACTIONS_KIND,
        Some("1"),
    )?
    .clone();
let bootstrap_factory = factories
    .get_by_name(
        drasi_bootstrap_provider_sqlite::SQLITE_COORDINATED_KIND,
        Some("1"),
    )?
    .clone();
```

The SQLite plugin has three source kinds. `drasi.source/sqlite-changes` sends
each change and `drasi.source/sqlite-transactions` each committed transaction;
neither keeps what it sent. `drasi.source/sqlite-replay-transactions` also
keeps each committed transaction in a journal in its database until the query
has committed it, so it can send it again after a restart. A persistent query
requires that of its producer (`restartableOutput`,
[Chapter 5](#declare-what-a-component-guarantees)), so the lesson uses the
journal kind, with `coordinatedSnapshot: true` for the snapshot of
[Chapter 11](#follow-stockrooms-sqlite-source). `initSql` creates the
`Product` table on every connection the source opens, including the snapshot
connection. The REST token is a secret: the configuration refers to it, and a
secret store resource in the same batch resolves it. This lesson generates a
new token and a free loopback port on every start; a real application keeps
both in its own configuration.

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

The source's `source_progress` dependency names the state store that keeps
its **port view**: the graph's record of the positions the source's
subscribers have saved, together with the incarnation of the source's durable
output. The source resumes from it after a restart, and
[Chapter 11](#subscribe-restart-and-catch-up) shows how subscribers share it.

The batch declares the two resources this specification names, in
`persistence.rs`. `inventory-secrets` is a secret store, a
`ConfigurationResolverResource` over a `HostConfigurationResolver` that holds
the token (`with_secret`). `inventory-view` is the RocksDB store itself, as
`QueryStateStoreResource::handle(ResourcePurpose::StateStore, …)` gives it.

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

Stockroom reads the file four times a second, so several saves between two
reads reach SQLite as one change; the file is not a history. Once a change
commits in SQLite, the source's journal keeps it until the query has committed
it, and from there on it survives a process restart. Losing the disk, and
effects on a remote supplier, need designs of their own.

Stockroom reports the journal's pending count **before it lets the alert
reaction handle anything**. `Saved reorders` comes from the reaction's own
store, not from the query's results, so the query can hold a low-stock row
whose reorder is still waiting to be handled; Chapter 12 shows one.

The `--state` lesson takes the products' plain fields and refuses the
normalization payloads of Chapter 5 (keep those in `encoded-inventory.json`).
Invalid input stops this lesson with an error; correct the file and reopen the
same state directory.

#### Name the state that must survive

```mermaid
flowchart LR
    Input["Retained input"] --> Query["Query state and input checkpoint"]
    Query --> Output["Live results and query outbox"]
    Output --> Journal["Outgoing journal"]
    Journal --> Reaction["Reaction state and completion"]
    Config["Saved application definition"] -. rebuilds components .-> Query
```

These stores answer different questions. The query's indexes hold the graph
elements and partial results it needs to keep its answer up to date. A
checkpoint says which input the query has committed. Live results give a
reaction's snapshot input its starting contents (Chapter 12); an outbox keeps
output the query has not yet handed over. A reaction's completion record says
what that reaction finished. Saved configuration (Part IV) says which
components to build again.

Each piece of saved state has one **owner**: the object that writes it and
decides when its writes commit. The query's index bundle owns its indexes,
checkpoint, live results and outbox, and commits them in one transaction. A
`QuerySourceProgress` is the progress owner where the query publishes the
input it has committed (Chapter 11). A `DeliveryRunner` owns a reaction's
completion records (Chapter 13). Saving one owner's state doesn't save
another's: a persistent checkpoint beside a volatile result view, for example,
is not a recoverable reaction, because after a restart it can skip work whose
result it lost.

#### Select a state store

The first example uses `InMemoryStateStore`. The starter's `persistence`
feature selects the RocksDB state store, an optional dependency in its
`Cargo.toml`:

```toml
drasi-state-store-rocksdb = { path = "../drasi-core/components/state-stores/rocksdb", optional = true }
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
let state_store: Arc<dyn StateStore> = Arc::new(
    RocksDbGraphStateStore::new(
        "./stockroom-state",
        RocksIndexOptions::new(false, false, budget),
    ),
);
```

The options select archive support, direct I/O, and the shared memory
budget. Set archive support to `true` when the historical version functions
from Chapter 3 require it. `with_sync_writes(true)`, like the factory's
`syncWrites` setting, syncs the write-ahead log before each commit returns, so
a commit also survives an operating-system crash or power loss, not only a
process restart. It changes no declared capability: `persistence` means
surviving a process restart. Stockroom leaves sync writes off, so its
guarantee covers a process restart. Cloning a budget shares its underlying
cache and write-buffer resources; constructing independent budgets does not.

If you swap only the file lesson's store for RocksDB, the graph refuses the
edge from `inventory`: a persistent query needs a producer it can read again
after a restart (`restartableOutput`, Chapter 5), and the file source isn't
one. That is why this lesson uses the SQLite source.

Stockroom constructs its persistent query directly. It differs from
Chapter 1's query in two places. `source_transactions` makes it apply each
SQLite transaction whole ([Chapter 14](#14-preserve-transactions)); `limits` is
the same `SourceTransactionLimits` the source uses. Its `source_progress`
dependency names the progress owner where it publishes the input it has
committed ([Chapter 11](#follow-stockrooms-sqlite-source)).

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
    state_store.clone(),
)?
// The query commits its source positions in its own progress; the
// source's port view reads them from there.
.with_dependency("source_progress", progress_id.clone());
```

Keep the instance ID, graph ID, query ID, output stream, and storage directory
the same each time you reopen the state. A different instance should use its
own storage directory: `with_id` doesn't separate the paths of stores the
application opens itself.

Because its state survives a restart, a RocksDB query also describes its output
as durable: the output keeps its producer identity and can replay from a
committed position. That is what lets an exactly-once subscriber connect to it
([Chapter 5](#declare-what-a-component-guarantees)); an in-memory query's
output is volatile.

For each component, a state store creates an `IndexBundle`: the component's
indexes, and the one transaction that commits them together with its
checkpoint, live results and outbox. Only writes in one bundle commit
together; two stores opened on the same file do not.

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

With a complete atomic state store, the query's state, its input checkpoint,
its result sequence, its live rows and its retained output commit together. A
failed transaction never leaves a committed input position that skips state
it didn't commit.

A query publishes atomically by default: its output commits in the same
transaction as its state. In a graph definition, an entry's
`publication: nonAtomic` selects the weaker mode, which can commit the state
before it publishes the output; an interrupted publication then needs
recovery. Non-atomic publication doesn't make an incomplete state store
atomic.

A restarted query restores its results, but **saved results are not delivery
confirmation**. The query keeps the output it has not yet handed over in its
outbox and publishes it again after a restart. Chapter 12 shows the connection
that keeps that output until the reaction has it, and Chapter 13 the
reaction's side; neither makes an external action atomic.

#### Choose recovery policy instead of hiding corruption

A persistent query's saved state is valid only for the settings that produced
it and for the input positions it saved. Under the default **Strict** recovery
policy, a query refuses to start when that no longer holds: its configuration
changed, its first load was interrupted, its source no longer has the history
it needs, or its saved state is inconsistent. The error tells you the query
can't truthfully continue from where it stopped.

To recover, you **reset** the query: discard its saved state so that it starts
again as a new query would, rebuilding its state from its bootstrap
(Chapter 11). Stockroom's persistent lesson resets by starting from an empty
state directory. Removing a component (`DrasiLib::remove_component`,
Chapter 7) also erases everything it holds, so adding it again resets it;
DrasiLib refuses to remove a component that others depend on. Saved
configuration plans resets for you:
[Chapter 18](#change-a-components-configuration) shows when a configuration
change resets a component. An update plan's `Reset` is the only reset that
needs no bootstrap: it discards the state without a snapshot.

The **AutoReset** policy lets the query reset itself when it meets one of
those conditions. Choose it only when the source can rebuild the state and a
rebuild is acceptable to the application. Select it with
`drasi_lib::Query::with_recovery_policy(RecoveryPolicy::AutoReset)`
(`recoveryPolicy` in a serialized `QueryConfig`), or with the query plugin's
`recovery` setting, `strict` by default or `autoReset`; Stockroom's
`PluginQuery` would write `"recovery": "autoReset"` into its settings. This
`recovery` setting is the query's own; a graph definition entry's `recovery`
key states a failure boundary instead
([State a failure boundary](#state-a-failure-boundary)).

AutoReset, like every reset outside an update plan, requires a configured
bootstrap to rebuild from: a provider, or an input that gives its starting
state. Without one, the configuration is refused
with `recovery: autoReset requires a configured bootstrap to rebuild state
from`. It also refuses a reset while the query's persistent output still has
durable destinations bound to it (`complete pending output and unbind its
durable destinations before resetting query state`): finish or remove those
destinations first, because AutoReset is not permission to discard what they
are owed. A reset rebuilds the query's state, not the state of its sources.

The settings that produce the state are its text, its language, its inputs
and their pipelines, its joins and its output stream. Reopen a directly
constructed persistent query with any of these changed, and Strict recovery
refuses to start it. To change them safely, save the application's
configuration ([Chapter 17](#17-save-and-restore-an-application)): a
configuration change then plans what happens to the query's state
([Chapter 18](#change-a-components-configuration)). Renaming the query's
storage to get past the refusal starts it from nothing and leaves its old
state behind.

#### State a failure boundary

Stockroom states the guarantee it promises as a **recovery requirement**, and
the graph checks it. A requirement names a subscriber, a failure scope and the
guarantees that every input reaching the subscriber must have:

<!-- excerpt: stockroom/src/persistence.rs#recovery-requirement -->
```rust
/// What the persistent lesson promises the alert reaction: every input on its
/// path survives a process restart, from SQLite's commit to the saved reorder.
fn recovery_requirement() -> RecoveryRequirement {
    RecoveryRequirement {
        subscriber: component_id(759),
        scope: RecoveryScope::Failure(FailureMode::ProcessRestart),
        guarantees: [
            RecoveryGuarantee::Acceptance,
            RecoveryGuarantee::Replay,
            RecoveryGuarantee::CommittedProcessing,
        ]
        .into(),
    }
}
```

`subscriber` names the component whose inputs must meet the guarantees, here
the alert reaction. The graph checks every path of data edges that reaches it,
and no other branch. `RecoveryScope::Failure(FailureMode::ProcessRestart)` asks
that the guarantees survive a process restart; `RecoveryScope::MemoryLifetime`
asks only about the life of the current process.

| Guarantee | What it asks of the path |
|---|---|
| Acceptance | Success returned to a producer protects the input it handed over |
| Replay | Accepted input can reach the subscriber again after an interruption |
| CommittedProcessing | Each component's state, input progress and output commit together |
| Publication | The subscriber's own committed output reaches recoverable storage before it is released |

Publication is about what the subscriber itself publishes, so it fits a query
and not the alert reaction, which publishes nothing; Stockroom leaves it out.
`RecoveryGuarantee::ExternalEffects` also exists, but no component can prove
it: protection against duplicate effects belongs to the destination's own
protocol ([Alternative: complete an external action](#alternative-complete-an-external-action)).

Stockroom passes the requirement to its batch with
`.require_recovery(recovery_requirement())`. The graph checks it when the
batch is built, for the components already constructed, and again when each
component on the path starts. After startup Stockroom asks for the same check
as a report, which never fails:

<!-- excerpt: stockroom/src/persistence.rs#recovery-report -->
```rust
let report = core
    .graph_control()?
    .recovery_report(recovery_requirement())
    .await?;
println!(
    "Recovery requirement for alerts: {} across {} components.",
    if report.satisfied() { "met" } else { "not met" },
    report.participants.len()
);
```

`GraphControl::recovery_report` returns a `RecoveryPathReport`: the components
on the path (`participants`) and the `issues` found, and `satisfied()` is true
when there are none. That is the line at every start, `Recovery requirement for
alerts: met across 3 components.`: the source, the query and the reaction.

The check reads `StorageDurability`, which each store reports: whether
committed data survives a process restart, as a `FailureSurvival` in its
`process_restart` field (`Guaranteed`, `NotGuaranteed` or `Unknown`). Only
`Guaranteed` provides the `persistence` capability, which has no grades. The
RocksDB store declares it; a store's name containing "persistent" proves
nothing. Chapter 1's in-memory Stockroom couldn't meet this requirement: its
query keeps nothing across a restart.

**What the persistent Stockroom guarantees.** Every product change that SQLite
commits reaches the saved reorders exactly once, even if Stockroom stops
between any two steps. Edits that Stockroom never read from the file are not
covered, because it samples the file, and neither is losing the disk or, with
sync writes off, an operating-system crash or power loss. Keep the same
directory, instance ID and component IDs when you reopen it. An effect outside
Stockroom, such as a message to a supplier, needs the destination's own
protocol (Chapter 13).

**Requirements and claims.** Chapter 5's claims and a recovery requirement
check different things. Claims are what a component says about itself and its
ports; the graph matches them on every edge as it binds, whether or not you
state a requirement. A requirement is checked only when you declare one, and
it reads each component's **recovery contract** (`ComponentRecovery`) instead:
what the component actually built, such as the transaction its state commits
in, the progress owner it publishes to and the journal it reads. The Host SDK
builds a plugin component's contract from the services it binds; a component
linked into the application builds its own
([Expose an honest component contract](#expose-an-honest-component-contract)).
In a graph definition, a component's `recovery` entry states a requirement for
it: `recovery: {failureScope: processRestart, guarantees: [acceptance, replay,
committedProcessing]}`
([reference](../../../docs/reference/graph-definition.md#delivery-snapshots-and-recovery)).

**Try it.** Ask for a guarantee the path can't give. Add
`RecoveryGuarantee::ExternalEffects` to the list in `recovery_requirement`,
then run with a new directory:

```sh
cargo run --locked --features persistence -- --state ./state/effects
```

The graph refuses to bind the path and logs why, the source waits for its
connections, and after 10 seconds Stockroom gives up. With the long lines
shortened (`…`), the terminal shows:

```text
Starting persistent Stockroom in ./state/effects.
… ERROR drasi_lib::graph::engine::controller::dependencies: Deferred connection failed: recovery requirement for 00000000-0000-0000-0000-0000000002f7 is not satisfied: [RecoveryIssue { participant: Component(…), guarantee: ExternalEffects, reason: MissingExternalEffectContract }]
Stockroom: wait for component 'inventory' readiness (Waiting for connection for '…:out', connection for '…:bootstrap'; a connection failed: recovery requirement for 00000000-0000-0000-0000-0000000002f7 is not satisfied: […]): deadline has elapsed
```

`…02f7` is the alert reaction, `component_id(759)`. Remove the line again
before you go on.

#### Use other storage services for their intended purpose

A source's or reaction's own durable key/value state uses the component state
service ([`ComponentState`](../../src/graph/component/state.rs)). A plugin
declares `HostServices.component_state` and receives the service as
`ServiceBindings::state`; only sources and reactions can declare it. It is
scoped to one component, stored in a state store, and
[bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits).
Each commit is atomic, and a source's state can commit together with the input
it admits (`SourceAdmission::admit_with_state`). Erasing disposal deletes it.
Use it for small private state such as projection or cursor data, not as a
general multi-component store.

A source that accepts writes from outside the graph keeps their history with
**source admission**: a journal the graph owns, which commits each change the
source submits before the source answers the client. It is a persistent
`QosChannel` with admission recovery, bound to the source's `admission`
dependency ([Alternative: durable source admission](#alternative-durable-source-admission)
shows it, and a managed definition declares it as a `qos` resource entry with
`admission` recovery). Its positions are journal positions, not element
namespaces. The journal never drops an accepted write: while it is full, a
submission is refused (the network sources answer HTTP 429 or gRPC
`RESOURCE_EXHAUSTED`) and the caller retries it.

A reaction that keeps a view doesn't save which input it handled: at every
start its snapshot input gives it its inputs' current contents
([Chapter 12](#recover-a-keyed-view-at-every-start)).

An admission journal, a query outbox and a configuration store are not
interchangeable: each proves only that work reached its own boundary.

**Summary.** Stockroom keeps its query state in RocksDB and reopens it after a
restart, because its index bundle commits the query's state, checkpoint and
output together. Strict recovery refuses state that no longer matches its
settings or its source, and a reset rebuilds it from its bootstrap. Stockroom
states what it promises as a recovery requirement, which the graph checks
against each component's recovery contract at every start, and
`recovery_report` shows the result. The next chapter shows where a new query's
starting state comes from.

### 11. Join snapshots to live input

Stockroom's file source begins with the current file. A source with separate
snapshot and live-change interfaces needs a coordinated boundary when loading
initial inventory: a database dump followed by a subscription can miss changes
made between the two, and applying both the dump and those changes can apply a
change twice. At the end of this chapter you will have watched Stockroom's
persistent query start from a snapshot of the SQLite table, and you will know
how a query hands over from a snapshot to live changes without a gap or a
duplicate.

**Bootstrap** is that initial load together with its **handover** to live or
replayed input. The component serving the snapshot also reports its **handover
boundary**: the source positions the snapshot covers. The subscriber commits the
snapshot together with that boundary, then processes only input after it.

A query receives its initial data in one of three ways: from the producers it
subscribes to, over its data edges; from a provider node connected to its own
`bootstrap` input; or from a provider object attached to the query itself.
Loaded sources, including database sources, and query chains use the first
way, so this chapter explains it first. Stockroom's
persistent SQLite lesson pairs a provider node with its source, described in
[Follow Stockroom's SQLite source](#follow-stockrooms-sqlite-source).

#### Connect a bootstrap provider

A **bootstrap provider** is a component that serves snapshots and nothing else.
It has its own role, `ComponentRole::BootstrapProvider`, the fifth
graph-component role beside source, continuous model, reaction and service; see
[Use component roles deliberately](#use-component-roles-deliberately). A
provider has no data ports, so it never emits live changes.

Bootstrap data has its own kind of port. **Data ports** (`PortKind::Data`)
carry live envelopes; **bootstrap ports** (`PortKind::Bootstrap`) carry only
snapshot sessions. Either kind may stay unconnected: an unused port is a valid
declaration, not a wait
([Chapter 7](#separate-acceptance-construction-and-readiness)).
A bootstrap input is conventionally named `bootstrap` and a bootstrap output
`snapshot`:

| Component | Data ports | Bootstrap ports |
|---|---|---|
| Bootstrap provider | None | `snapshot` output |
| Source that relays snapshots | `out` | `bootstrap` input and `snapshot` output |
| Query (query plugin) | `in` and `out` | `bootstrap` input and `snapshot` output |
| Reaction with snapshot inputs | `in` | `bootstrap` input (`bootstrap.<port>` for each of several) |

Every source loaded through the Host SDK has both bootstrap ports. A source
written in Rust declares them only when it relays snapshots, as described in
the next section. Reactions serve no snapshots.

A **bootstrap edge** connects a provider node's `snapshot` output to a
component's `bootstrap` input. It is the only bootstrap connection you make
yourself: a data edge carries its producer's starting state as well. When
`inventory.out -> low-stock.in` binds, the graph pairs `inventory`'s
`snapshot` output with `low-stock`'s `bootstrap` input for that edge, so
`low-stock` asks `inventory` for its initial data. For `low-stock` to start
from the existing inventory, connect a provider to `inventory`'s `bootstrap`
input; `inventory` passes the provider's snapshot on to `low-stock` over the
data edge:

```text
inventory-bootstrap.snapshot -> inventory.bootstrap    bootstrap edge
inventory.out                -> low-stock.in           data edge, with inventory's starting state
```

An edge that should follow changes only declines the starting state with
`.relationship_policy(edge, RelationshipPolicy { initial_state: Some(false), ..Default::default() })`
on the batch.

Connect a bootstrap edge with the same `connect` call and the same kind of
bounded pipe as a data edge. The graph routes no live envelopes over it.
Instead, it hands each component the pipe ends of its bootstrap connections
through `Component::bind_bootstrap`. Bootstrap edges take part in dependency
ordering and cycle checks, and inspection shows them like data edges.

The graph rejects bootstrap wiring that breaks these rules:

- A bootstrap edge starts at a bootstrap provider. An edge from any other
  component's `snapshot` output is refused with `an explicit bootstrap edge
  must be a provider attachment; connect the data ports to initialize from
  upstream`.
- A component accepts at most one provider edge (`can have only one startup
  provider`), however many bootstrap inputs it has.
- A component has one bootstrap input, or one for each data input whose
  starting state it reads.
- A query bootstraps either from the producers it subscribes to or from one
  provider connected to its `bootstrap` input, never from both.

When a bootstrap edge binds, the graph also compares facts both components
declare: the pairing protocol a provider requires, the source namespace and
element identities it serves, and the kinds of completion the subscriber accepts.
A mismatch leaves that edge unbound and the subscriber reporting a binding failure
until either side changes or the edge is removed; the graph change itself is
accepted and the rest of the graph keeps running. A graph definition is checked
before it is committed: there a mismatch refuses the definition at the
subscriber's `bootstrap.provider`. The
[bootstrap provider standard](../../../components/bootstrap-providers/STANDARD.md#what-the-graph-checks)
lists the checks.

`BootstrapProviderComponent` turns a `SubscriberBootstrapProvider`, the
interface of
[Alternative: write an in-process bootstrap provider](#alternative-write-an-in-process-bootstrap-provider),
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

The subscriber drives each **bootstrap session**. When a query that takes a
starting state starts, it sends a `BootstrapRequest` upstream as a
[control notification](#use-readiness-and-control-relationships), to one
producer at a time. The request identifies the session and the query, says whether
the query stores its bootstrap state durably, carries any state this producer
returned to the query in an earlier session, and lists the node and relation
labels the query reads. The labels come from the query text and its input
selections. A query whose middleware or input pipelines can rename labels, or
that matches an unlabeled node or relation, sends no labels, which means
unrestricted. Providers select only the tables, endpoints or collections that
can produce a requested label.

The producer answers on the bootstrap pipe to that one query: a begin marker,
the snapshot records, then a completion or a failure with its reason. A
completion carries the handover boundary as `BootstrapWatermark` values and can
carry state for the query to keep. Every message names its session, so the
query ignores messages from a session it no longer waits for.

A source between the provider and the query **relays** the session. It opens its
own session with the provider on its `bootstrap` input, passing on the query's
identity and labels, forwards the records and any failure, and then completes
with its handover boundary: the positions in its own live output that the
snapshot covers. The query commits the snapshot with that boundary and skips the
live changes it covers; later changes are live input.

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

A session does not pause live output, with two exceptions. A relaying source
that keeps a port view of its subscribers' progress holds its live output on
its very first start, when no subscriber has saved progress for it or
completed a bootstrap, until the first relayed session completes; a source
without a port view, such as the HTTP source, holds nothing. And a paired
SQLite source pauses its live stream while it reads a late subscriber's
snapshot (see [Subscribe late](#subscribe-restart-and-catch-up) below).

A source loaded through the Host SDK hands over exactly the watermarks its
provider reports, and a paired provider reports positions in its source's own
output. A snapshot without watermarks, such as an HTTP or SQLite file snapshot,
gives no handover boundary: a change made while it is read can arrive both in
the snapshot and as live input. Keep writers quiet until such a load finishes, or
order initialization in the application.

A source written in Rust relays with `BootstrapRelay`. Create it with
`BootstrapRelay::new` and a handover function that returns the source's live
boundary for a request. The relay calls the function before the provider reads,
and uses that boundary only when the provider completes without watermarks; a
provider's own watermarks pass through unchanged. Bind the relay in
`bind_bootstrap`, return it from `control_handler`, call `hold_live` on a first
start, and await `live_released` before emitting live output.

#### Subscribe, restart and catch up

A producer serves any number of **subscribers**: the queries, continuous models and
reactions connected to its outputs. A component **subscribes** when its edge is
added and **unsubscribes** when the edge is removed. Each subscriber has its own
pipe and its own saved position, so subscribing, stopping, restarting or
unsubscribing one subscriber never restarts or renumbers the producer for the
others.

**Subscribe late.** A query added while its source is running is a **late
subscriber**. It gets its own session and its own handover boundary. The other
subscribers keep receiving live changes, and the late subscriber skips the live
changes its snapshot covers. A paired SQLite source pauses its live stream while
it reads a late subscriber's snapshot, because the snapshot and the live writes
share one exclusive lock; the snapshot's transaction deadline bounds the pause.

A late subscriber never restarts its producer or asks it to send its earlier
output again: the `chain` lesson of
[Chain maintained outputs](#chain-maintained-outputs) adds one to a running
query, and Chapter 18's
[live webhook](#add-a-new-alert-destination-while-running) subscribes to a
running query and receives changes only.

**Restart.** A persistent query that completed its bootstrap takes no fresh
snapshot when it restarts. It sends a *resume* request, with the state it saved,
to each producer that returned state. The producer restores that handover, such
as a paired source's live boundary, and completes without records; replay then
continues after the saved checkpoints. A volatile query instead rebuilds its
view from a fresh snapshot, including removals made while it was stopped.
If its pipes skipped nothing while it was stopped, it keeps its view and
resumes from them instead. That happens when a configuration change restarts
it: while a configuration change restarts a subscriber, the graph keeps
filling its pipes instead of discarding what arrives
([Chapter 18](#change-a-components-configuration)). The table in
[Know what a query does at each start](#know-what-a-query-does-at-each-start)
lists every starting state.

**Catch up.** The bounded pipe of a stopped or failed subscriber is switched
off at once, so it never holds back its producer or the other subscribers, and
the producer keeps no history for it while other subscribers run. A subscriber
behind a QoS journal is different: the journal keeps what it hasn't processed,
and that subscriber holds the journal's capacity until it catches up
([Chapter 12](#protect-query-output-handoff)). A subscriber that a
configuration change restarts or replaces keeps its bounded pipes on while it
is stopped, so what its producers send meanwhile waits for it; the pipes go off
if it does not start again. When a persistent query
returns behind its source, its bootstrap request carries a **catch-up** request:
the position it saved. A database source with a paired provider answers from
its own history, on the returning query's bootstrap pipe, while the other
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
history. The PostgreSQL and SQLite sources then keep history only up to their
`stoppedHistoryLimitBytes` and release the oldest beyond it, so a stopped
application cannot fill the database's disk. The MySQL and SQL Server sources
keep no history of their own: the server's binlog expiry or CDC cleanup
retention decides how long a query can stay away. A query that returns behind
the released history takes a new snapshot or fails, as above. The
[plugin catalogue](../../../docs/reference/plugins.md#catch-up-and-stopped-history)
lists each source's limit.

**Check catch-up at binding.** A query that saves its progress must be able to
catch up. When its source can neither replay its history to that query nor
re-read its live stream, the graph refuses the query's edge with
`CatchUpUnavailable` when it binds, instead of failing later. A memory query
takes a new snapshot when it returns, so it is never refused. For a database
source, connect the paired provider to the source's `bootstrap` input and the
source's output to the query, as in
[Pair separately loaded SQLite components](#pair-separately-loaded-sqlite-components),
rather than attaching the paired provider to the query itself.

**Subscribe on two paths.** A query can be reached by one producer directly and
also through a pass-through continuous model, such as middleware that only maps
changes. Each path keeps its own saved position, delivers each change once and
advances at its own rate.

#### Choose where a query's initial data comes from

| Initial data from | Wiring | Use it for |
|---|---|---|
| Each input's starting state | The data edge `source.out -> query.in` or `upstream.out -> query.in`; the graph pairs the producer's `snapshot` output with the query's `bootstrap` input | Sources with providers, and query chains |
| One local provider | `provider.snapshot -> query.bootstrap` as the query's only bootstrap edge | A snapshot for an input that cannot relay one |
| An attached provider object | `QueryBootstrapResource` under the query's `bootstrap` dependency | Inputs that give no starting state |

**Bootstrap from an upstream query.** Every query serves its committed results on
its `snapshot` output. Connect `upstream.out -> downstream.in`, and the
downstream query starts from the upstream's current answer. The completion
carries the upstream's output cursor
as the boundary, so output covered by the snapshot is skipped. If the upstream's
results do not become ready in time, the session fails. One query can
bootstrap from a relaying source and an upstream query together; it reads
their sessions in turn.

After a restart, a volatile downstream query loads a fresh snapshot of the
upstream's answer. If its pipe skipped nothing while it was stopped, it keeps
its view and resumes from the pipe instead, as above.

A persistent downstream query needs a connection that provides `persistence`,
such as a persistent QoS channel: it requires `restartableOutput` of its
inputs, and no query's output provides that, persistent or not. Such a chain
has a limit after an abrupt stop. The downstream query takes no fresh
snapshot, and nothing replays the upstream output it had received but not yet
committed, so that output can be lost. The downstream query detects the loss
when the next upstream output arrives, fails with `graph input logical
progress has a gap`, and fails the same way after every restart; AutoReset
doesn't repair it, because the gap is found while processing rather than at
startup. Keep a chained query volatile when it must survive an abrupt stop.

The query builder asks each input for its starting state when bootstrap is
enabled and the query has no local provider; an input whose `enable_bootstrap`
is `Some(false)` follows changes only. In
[Chain maintained outputs](#chain-maintained-outputs), Stockroom's `chain`
lesson shows a query subscribing late with and without a starting state
(`chain --no-bootstrap`).

**Use one local provider.** A provider node connected directly to a query's
`bootstrap` input is that query's **local provider**. It must be the query's
only bootstrap edge, and the query never asks its inputs for snapshots. With the
query builder, name it with `Query::with_bootstrap_provider`
(`bootstrapProvider` in a serialized `QueryConfig`; a graph definition writes
`bootstrap: {provider: <name>}`). Bootstrap must be enabled, the provider
cannot also be a data input, and the builder connects the edge. One provider
node can serve several queries, each over its own edge and session. A local
provider has limits that a relaying source does not:

- A provider that serves a source's records, such as the HTTP or SQLite file
  snapshot, learns which source it serves from the graph: the one source the
  query reads. If the query reads several sources, or none, the edge doesn't
  bind.
- A paired provider needs its source's relay, so it cannot be local.
- The query receives only the provider's own watermarks, so a snapshot without
  them gives no handover boundary.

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
source, the SQLite plugin's `drasi.source/sqlite-replay-transactions` factory
with `coordinatedSnapshot: true`, coordinates its own initialization: one
`drasi.bootstrap-provider/sqlite-coordinated` provider node is connected to the
source's `bootstrap` input, and `low-stock` has only its data edge from the
source, which it asks for its initial state. Two `source_progress`
dependencies, one on each side, keep the positions:

- The query's `source_progress` is its progress owner, `inventory-progress`, a
  `QuerySourceProgress`. The query publishes there the source positions it has
  committed.
- The source's `source_progress` is a state store, `inventory-view`. The graph
  keeps the source's port view there: the positions its subscribers saved, and
  the incarnation of its durable output. A durable source without it fails to
  start, because the graph has nowhere to keep that incarnation; the source
  specification in
  [Run the complete restartable path](#run-the-complete-restartable-path)
  binds it.

The query's progress owner and the provider node are declared like this:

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
limits. `.with_persistence(true)` declares that the progress resource provides
`persistence`. That is true here only because the query keeps this progress in
its RocksDB indexes; don't declare it beside an in-memory query.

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

**Try it.** Watch a new query start from the snapshot. Run the persistent
lesson on `./state/stockroom` again, lower bolts to 3, wait for
`Saved reorders: [{"sku":"bolts","quantity":3}]`, and use Ctrl-C. Then copy
only the SQLite database into a new directory and start Stockroom there:

```sh
mkdir -p state/copy
cp state/stockroom/inventory.sqlite state/copy/
cargo run --locked --features persistence -- --state ./state/copy
```

The new directory has no query state, so the query takes its starting state
from the provider's snapshot of the `Product` table. The file and the
database agree, so Stockroom writes nothing, and the reaction saves no reorder:

```text
Starting persistent Stockroom in ./state/copy.
Recovery requirement for alerts: met across 3 components.
Saved reorders: []
No pending alerts in the output journal at open.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
```

A query publishes changes to its answer, not the answer it starts with, so
nothing told the reaction that bolts is low. Now restock bolts to 8:

```text
Saved reorder changes through query sequence 1.
Saved reorders: []
```

The query publishes a change, the removal of bolts's row, so the snapshot gave
it the low-stock row. A reaction that must know the current answer when it
starts declares a snapshot input
([Chapter 12](#recover-a-keyed-view-at-every-start)).

#### Know what a query does at each start

What a query does when it starts depends on the state it saved:

| Saved state at start | What the query does |
|---|---|
| None: its first start | Takes a snapshot with a handover boundary, and commits the snapshot with the positions the boundary covers |
| A completed persistent bootstrap | Takes no snapshot; replays its inputs after the positions it saved |
| A completed volatile view | Reloads its inputs, including what was removed while it was stopped; it does this under Strict too |
| An interrupted first load of a persistent query | Stays incomplete: Strict refuses to start it, and only a reset rebuilds it |
| The source's history no longer reaches the saved position | Strict fails; AutoReset resets the query if it has a bootstrap to rebuild from, and refuses while durable destinations are bound to its output |
| A durable producer's output began another incarnation | The subscriber fails: a durable output begins another incarnation only when it is recreated or reset, and that change plans its subscribers' rebuild too ([Chapter 18](#change-a-components-configuration)) |
| A volatile producer's output began a higher incarnation | A new numbering: the subscriber follows it from its first change |
| Its starting-state read failed | The start fails with the provider's failure kind. A retryable one, such as a refused connection, is started again by reconciliation; a volatile query that already began loading needs AutoReset to load again |
| More live changes arrived during its snapshot than `bootstrapWindow` holds | The start fails without exposing a partial state. The next start captures the live changes again within the same limit and takes a new snapshot |
| It resets its output while a subscriber holds its old starting state | A subscriber that keeps nothing durable is rebuilt and reads the new starting state. One that keeps state built from the output refuses the reset (`resetRequired`, not retried): rebuild or remove that subscriber |

Live pipes are already bound while the snapshot is read. Buffered changes that
the boundary covers are skipped; later changes are input work. Completing a
bootstrap makes the query ready but can leave replay to process, as the
[readiness table](#read-a-readiness-observation) explains.

#### Alternative: write an in-process bootstrap provider

A provider linked into the application implements drasi-lib's
`drasi_lib::graph::SubscriberBootstrapProvider`; a provider node calls it for
each session, and a query calls an attached provider directly. A provider
plugin implements the plugin SDK's `DurableBootstrapProvider` instead
([Chapter 23](#23-write-a-bootstrap-provider-plugin)). Both work with the
subscribing query in the same order:

1. `prepare` (or `prepare_with_state`) opens the source subscription and
   answers `Ready`, `RefreshVolatile` or `ResetRequired`: whether the query's
   saved state can be reused, must be reloaded, or needs a reset. Report a
   database failure as a failure; an empty snapshot means the source was
   empty at its boundary. Behind a provider node a session goes on only from
   `Ready`; for a volatile query the node retries a `RefreshVolatile` answer
   once with empty state.
2. `has_pending_snapshot` tells a first load from a start that only replays.
3. `snapshot` (or `snapshot_with_state`) returns a `BootstrapSnapshot`: the
   changes, and `BootstrapWatermark` values that name the stream, the source,
   the logical sequence and the source position the snapshot covers. A
   watermark must be the true boundary: a sequence counted from the rows of a
   dump is not a change-stream position, and zero is not a default for an
   unknown position.
4. `complete_snapshot` reports the boundaries known only after the snapshot
   closes, and `completion_state` the state for the query to keep.
5. The query commits the watermarks, its completed marker and that state
   together.

<a id="persist-external-initialization-intent"></a>

A provider that creates external state, such as a replication subscription,
writes its intent to the `BootstrapState` service it receives **before** the
external action, so that after a restart it finds and verifies the same
subscription instead of creating another. The state is kept in the query's
storage and is
[bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits);
a reset discards a completed handover but keeps an unfinished one's intent, so
the provider can clean up what it started. State that outlives a session, such
as a replication slot, belongs to the paired source, which removes it when the
source is erased.

A provider that reads the query's committed progress returns the query's own
`SourceProgressReader` from `recovery_reader`; the query refuses a provider
whose reader belongs to another progress owner. Dropping the snapshot stream
must cancel its work, and a provider with workers of its own awaits them in
`stop`. A successful `stop` doesn't prove that a provider can't be used
again: for a provider bound to a query as a resource, `freeze_for_retirement`
keeps anything from reusing it while a configuration change removes it
([Chapter 18](#retire-a-managed-durable-path-without-discarding-work)). The
trait's rustdoc lists the rules each method must follow.

Snapshot rows are not one database transaction. [Chapter 14](#14-preserve-transactions)
shows how a source sends each committed transaction to the query whole.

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
it twice. Each query compares replayed positions only with its own
checkpoint; never combine the counters of different queries.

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
provider node on its `bootstrap` input and connect each source's output to the
query: each data edge brings that source's starting state. The query reads the
sessions in turn
and commits all of their boundaries and completion states with its
completed-bootstrap marker; a partial load remains incomplete.

This combines initialization protocols, not their guarantees. The HTTP snapshot
gives no handover boundary, so the application must keep catalog changes quiet until the query
has loaded, and the sources share no single snapshot instant. The
[PostgreSQL and HTTP Trading example](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/examples/trading/server/trading-sources-only.yaml)
gives each source its own provider; the
[Host profile](#declare-shared-progress-and-composed-bootstrap-resources)
in Chapter 17 shows the same wiring.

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

If a persistent query's first load was interrupted, it stays incomplete under
Strict, however many providers feed it; only a reset, explicit or by
AutoReset, rebuilds it.

**Summary.** Bootstrap is a handover protocol, not just an initial load: a
snapshot together with the boundary it covers, after which the query takes
only live changes. Stockroom's persistent query starts from the paired SQLite
provider's snapshot and, once it has committed it, resumes from its saved
positions at every start without another snapshot. Providers are components
connected by bootstrap edges or objects attached to one query; either way, each
subscriber drives its own session. A query publishes changes to its answer,
not the answer it starts with, so a reaction that needs the current answer
declares a snapshot input, which the next chapter shows.

### 12. Retain input and replay output

An alert can be lost in two places: before the query has committed an
inventory change, and after the query has committed an alert but before the
reaction has handled it. The SQLite source's journal covers the first
(Chapter 10); this chapter covers the second, with the persistent journal
between the query and the reaction. At the end of this chapter you will have
watched that journal keep an alert across a restart, and you will have run a
view that is restored from the query's current rows at every start. Two
alternatives follow: source admission, for input that clients submit, and
views that rebuild from their inputs.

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

#### Register a bounded codec

A persistent journal stores envelopes, so it needs a codec that can decode and
check them again after a restart. `EnvelopeCodec` is the bounded JSON envelope
codec; `BinaryEnvelopeCodec` is the binary alternative. How the records inside
are encoded depends on their schema.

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

Register the schema of every record type the path carries. Decoding then
checks each record against its schema as well as the envelope's format.

#### Protect query output handoff

This is the path the SQLite-backed Stockroom uses. Open its output journal with
**replay receipts**: the journal's record of which outputs of its producer,
by identity and logical sequence, it has already accepted. When the query
publishes the same output again after a restart, the journal recognizes it
instead of storing it twice.

<!-- excerpt: stockroom/src/persistence.rs#output-journal -->
```rust
let journal = QosChannel::persistent_with_recovery(
    QosChannelDefinition {
        stream: StreamId::try_new("low-stock/out")?,
        capacity: size(128),
        durable: true,
        retention: RetentionPolicy::Backpressure,
    },
    state_store
        .create_indexes(GRAPH, &component_id(767))
        .await?,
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
persistent channel does not make some other edge durable. The query keeps its
committed output in its outbox until the journal has accepted it. If the
process stops after the journal accepted an output but before the query
recorded that, the query publishes it again after the restart, and the replay
receipts recognize it despite its new transport sequence.

The query recognizes the journal as the same destination by its component,
port, subscriber name and journal; keep those the same while output is
pending. A replacement with the same destination identity inherits the
unfinished work.

Earliest, Latest and After select a **new** subscriber's starting position;
rebinding, restarting or replacing an existing subscriber preserves its saved
cursor. Removing the subscriber's edge, or the subscribing component,
unsubscribes it and retires the cursor; subscribing the same name again starts
afresh from the new edge's start. Only unsubscribing or
explicit retirement releases its obligation.

#### Keep an alert across a restart

`EnqueueReceipt` proves that the journal accepted an envelope, not that the
reaction handled it; the reaction in Chapter 13 commits its work before it
completes each delivery. To bound a journal's bytes and its cache, open it
with `QosChannel::persistent_with_options`; the reference lists
[the journal's limits](../../../docs/reference/pipe-qos.md#optional-journal-resource-limits)
and the lower-level sending and acknowledgement APIs.

**Try it.** Hold an alert in the journal. Start the persistent lesson on a new
directory with `--hold-alerts`, which makes the alert reaction take each alert
and then wait instead of handling it:

```sh
cargo run --locked --features persistence -- --state ./state/held --hold-alerts
```

Lower bolts to 3 and save. The query commits its alert and the journal keeps
it, but the reaction doesn't save a reorder:

```text
Starting persistent Stockroom in ./state/held.
Recovery requirement for alerts: met across 3 components.
Saved reorders: []
No pending alerts in the output journal at open.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
Alert retained but not handled. Restart without --hold-alerts to complete it.
```

Use Ctrl-C. Stockroom stops the source and the query, then interrupts the
waiting reaction:

```text
Held alert handling interrupted; pending output remains saved for restart.
```

Run it again without `--hold-alerts`. The journal still has the alert, and
the reaction handles it once the instance has started:

```text
Starting persistent Stockroom in ./state/held.
Recovery requirement for alerts: met across 3 components.
Saved reorders: []
Pending alerts in the output journal at open: 1.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3}]
```

Stop and run it once more: the journal reports
`No pending alerts in the output journal at open.`, because the reaction
completed the alert. Stockroom computes the pending count as the journal's
`QosChannel::progress()`: the entries it has `accepted`, less those the
`alerts` subscriber has `processed`.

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
    state_store.create_indexes(GRAPH, &component_id(768)).await?,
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

`construction_scope` must be the application's instance ID; the persistent
companion passes `INSTANCE`.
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

`admit` never waits. When the admission mailbox is full, or the journal is busy
with another commit, it returns `Busy`; when the journal itself is full, it
returns `CapacityExhausted`. `register_producer` returned a `ProducerSession`;
retry either result with the same session, sequence and unchanged input. To wait for mailbox space and journal capacity instead, call
`admit_wait` and bound it with your own deadline:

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
Spawned workers and external callers keep using `admit` and `admit_wait`.

Retain the producer session, client sequence, and original content when a
response is lost. Resolve uncertainty with `producer_status`,
`admission_receipt`, or the identical retry. Changed or expired retries must
not become new input. Starting a new session to avoid an uncertain result can
duplicate business work.

Receipt history and producer counts are bounded. Plan capacity for the retry
window the client needs. State that finite retry window in the client contract
and retire producers explicitly with `SourceAdmission::retire_producer` when
their obligations permit it.

#### Recover a keyed view at every start

Reading a snapshot and then subscribing leaves a gap in which changes can be
missed, and applying both a snapshot and output that overlaps it can apply a
change twice. A reaction that keeps a view of a query avoids both by declaring
a **snapshot input**: at every start DrasiLib gives it its input's current
contents, then only the changes after them, with no gap and no duplicate.

An application reaction declares one when its constructor is wrapped in
`drasi_lib::application::snapshot_input`, and the definition declares the
reaction with `kind: drasi.reaction/application` and the query as its input.
DrasiLib then delivers the query's current contents first: one envelope per
input stream, on the reaction's `bootstrap` port, holding the input's whole
contents, which replaces what the reaction held for it. A plugin reaction
declares snapshot inputs too, and receives each input's starting state in one
or more envelopes
([Chapter 21](#keep-current-results-from-a-starting-state)).

Stockroom's definition mode builds each application reaction a definition
declares as such a view. DrasiLib calls the constructor for the component
`name` that `with_application_component` supplies, and `callback_for` builds
the reaction for the context DrasiLib gives it, so its descriptor has the
bootstrap port:

<!-- excerpt: stockroom/src/connect.rs#application-views -->
```rust
/// Builds each application reaction `definition` declares as a view. Its
/// input is a snapshot input, so at every start the view receives the
/// current rows of what it reads, then the changes after them.
fn with_views(
    mut builder: drasi_lib::DrasiLibBuilder,
    definition: &GraphDefinition,
) -> drasi_lib::DrasiLibBuilder {
    for (name, entry) in &definition.reactions {
        if entry.kind == "drasi.reaction/application" {
            let label = name.clone();
            builder = builder.with_application_component(
                name,
                snapshot_input(move |context: ApplicationContext| view(&label, &context)),
            );
        }
    }
    builder
}

/// A callback reaction that prints the rows it holds after each envelope.
fn view(label: &str, context: &ApplicationContext) -> anyhow::Result<ConstructedComponent> {
    let label = label.to_owned();
    let mut rows = ResultView::default();
    let reaction = ApplicationReaction::callback_for(context, move |input: InputEnvelope| {
        // The starting state arrives on the bootstrap port and replaces the
        // view; every later envelope is a change on `in`.
        let restored = input.port.as_str() == "bootstrap";
        let applied = if restored {
            rows.replace(&input.envelope)
        } else {
            rows.apply(&input.envelope)
        };
        let printed = applied.and_then(|()| {
            let current = serde_json::to_string(&rows.rows())?;
            if restored {
                println!("{label} restored: {current}");
            } else {
                println!("{label}: {current}");
            }
            Ok(())
        });
        std::future::ready(printed)
    })?;
    Ok(ConstructedComponent::reaction(Box::new(reaction)))
}
```

`replace` clears the view and loads the rows of the starting state; `apply` is
Chapter 4's method for changes:

<!-- excerpt: stockroom/src/main.rs#view-replace -->
```rust
#[cfg(feature = "plugins")]
impl ResultView {
    /// Replaces the whole view with `envelope`, an input's current rows, as
    /// a reaction with a snapshot input receives them at every start.
    fn replace(&mut self, envelope: &ChangeEnvelope) -> anyhow::Result<()> {
        let mut rows = HashMap::new();
        for operation in envelope.changes().operations() {
            if let ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } =
                operation
            {
                let row = QueryChangeCodec::decode_row(after)?;
                rows.insert(
                    after.identity().clone(),
                    QueryChangeCodec::row_values_to_json(&row.values),
                );
            }
        }
        self.0 = rows;
        Ok(())
    }
}
```

[view.yaml](stockroom/view.yaml) declares the view, `low-stock-view`, after
the persistent query of [current.yaml](stockroom/current.yaml): Stockroom's own
file source plugin, `stockroom.source/warehouse-feed`, reads `inventory.json`
(you write it in Chapter 20), and a persistent QoS pipe keeps its output for a
query on RocksDB. An application reaction says when it completes an input,
here `completion: handled`.

**Try it.** Restore bolts to 8 and run the definition:

```sh
cargo run --locked --features plugins,persistence -- definition view.yaml
```

The view starts from the query's current contents, which are empty. Lower
bolts to 3 and save:

```text
low-stock-view restored: []
Ready: running view.yaml. Ctrl-C stops.
low-stock-view: [{"quantity":3,"sku":"bolts"}]
```

Use Ctrl-C and run the same command again. The view keeps nothing of its own,
yet it prints the low-stock row before any change, because its snapshot input
gave it the query's saved rows:

```text
low-stock-view restored: [{"quantity":3,"sku":"bolts"}]
Ready: running view.yaml. Ctrl-C stops.
```

The view needs no checkpoint of its own: after a restart, the starting state
replaces it. Persist a view only when it must survive without its inputs;
replacement then clears and rewrites it, and an interruption retries the
replacement. A view that can't take a replacement declares no snapshot input
and receives only changes, as Chapter 4's `ResultView::apply` does: it refuses
a snapshot or a progress-only envelope, which says that a recovery decision
was made without business rows. Delete `state/view` to start the lesson
afresh. A snapshot input restores a view; an irreversible action still needs
its destination's own protocol (Chapter 13). A reaction that acts on every change
instead of keeping a view also asks for the changes its starting state covers
(`ApplicationReaction::with_covered_changes`), so a row that left and joined
again while it was down still reaches it as a leave and a rejoin; see
[Application components](../../../docs/reference/application-components.md#covered-changes-act-on-every-change).

**Summary.** The persistent journal between the query and the reaction keeps
each committed alert until the reaction has handled it, and its replay
receipts recognize an alert the query publishes again after a restart, so a
held alert survives Ctrl-C and is handled once. Source admission keeps the
input that clients submit, with receipts they can retry against. A reaction
that keeps a view declares a snapshot input and starts from its input's
current contents at every start. The next chapter makes "handled" mean
something durable.

### 13. Complete business work

An alert is not finished merely because it left a queue. Stockroom may update
application state or request replenishment from another system. Those two
destinations need different completion contracts. At the end of this chapter
you will have run a test that stops and starts Stockroom's alert reaction on
its own and finds its saved reorders intact, because the reaction saves each
reorder and its completion in one transaction. You will also know what a
remote effect needs.

#### Resume at the first unfinished operation

A `DeliveryRunner` is the drasi-lib object a reaction uses to record, in a
state store, which operations of each input it has completed. After a restart
it resumes at the first operation it had not completed. It records the input's
identity and content before any destination work, and moves past an operation
only once it has completed: if operation two fails, it doesn't acknowledge
anything after it, so keep the upstream envelope until the whole batch
finishes.

#### Construct the running reaction

Stockroom's `--state` mode uses a transactional reorder reaction. Its complete
runner construction is:

<!-- excerpt: stockroom/src/persistence.rs#delivery-runner -->
```rust
let indexes = state_store
    .create_indexes(GRAPH, &component_id(759))
    .await?;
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

The runner keys each operation on the delivery scope and the producer's
logical identity, never on a transport sequence that changes when the input is
sent again, or on the reaction's settings. A last-seen message number written
before handling is not the same thing. After interrupted handling, stop and
clean up the runner before you use it again, and await `shutdown` before you
release its storage.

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
repeat.

**Try it.** Stop and start the alert reaction alone:

```sh
cargo test --locked --features persistence durable_reaction_stop_start
```

The test lowers bolts to 3, waits for the reorder, stops the `alerts`
component and starts it again, checks that it is the same object (the same
generation) and still reads its saved reorders, then restocks bolts and checks
that the saved reorders become empty:

```text
test persistence::tests::durable_reaction_stop_start_keeps_its_state_owner ... ok
```

If `stop` closed the runner, the restarted reaction would fail at the restock,
because its runner could no longer open its store.

`DeliveryRunner::read_state` reads a named committed value through the same
runner. Stockroom uses it to print `Saved reorders` at startup and after every
completed batch: this is the reaction's own business state, not the rows the
query currently matches.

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
without a matching enumeration entry returns unavailable, not empty. Records
without a matching enumeration entry still process and recover, but Stockroom
then prints `Saved reorders unavailable: …` instead of the list, never an
empty list.

`SaveReorder` is the complete operation handler. It updates the record entry
and the enumeration entry and advances the handled counter, all through the
runner's borrowed `TransactionContext`, so they commit with the operation's
completion in one storage transaction:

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

The runner records whether it was opened for local transactions or for
external effects, and refuses to reopen its storage the other way. A retry
after a confirmed rollback is safe. After a commit with an unknown outcome,
the runner refuses more work (`recovery_required`) until you reopen it from
storage.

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

To send a whole input batch to a remote receiver, use `DeliveryBatch`. The
receiver computes the batch's `DeliveryBatchIdentity` itself, from the content
it decoded and its configured delivery scope, and compares it with the
request; it must not trust a digest the sender supplies.

#### Expose an honest component contract

A component linked into the application declares the recovery contract that a
recovery requirement reads
([State a failure boundary](#state-a-failure-boundary)) as a
`ComponentRecovery`, a `drasi_lib::graph` API. A plugin has none: the Host SDK
builds a plugin component's recovery contract from the services it binds. The
contract defaults to unknown. `stateless()` is valid only for a deterministic
component that preserves replay identity without hidden state, workers, timers
or external effects. Stateful processing must identify the transaction and
progress owner it relies on.

The reaction reports Handled only after its runner completes the batch.
`ComponentRecovery::transactional_delivery_reaction(&indexes)` describes the
transactional state and completion that this runner provides, and it is built
from the runner's own atomic index bundle. Returning
`ReactionCompletion::Handled` does not give a reaction that keeps its state in
an unrelated state store the same guarantee.

For external work, keep the destination's own confirmation rather than
advertising a stronger recovery contract than the destination provides: a
recovery requirement checks what the graph's components built, and it can't
prove what an external system does.

<a id="track-handled-input-without-claiming-persistence"></a>

#### Alternative: track handled input without persistence

A continuous model or `Handled` reaction that keeps its work in memory can
still avoid repeating input when it is stopped and started again in the same
process, for example a reaction that counts alerts and must not count an input
twice after a `stop` and `start`. It records the input it has handled without
becoming a query: bind its own `QuerySourceProgress` using
`ComponentRecovery::with_volatile_input_progress`; Host factories expose the
equivalent optional `input_progress` Checkpoint dependency.

The graph publishes that owner's progress only after successful handling,
all output acceptances, continuations and completion callbacks. It also handles
batching and replay filtering. A failed or cancelled operation cannot publish
a handled prefix as if the whole operation succeeded. The plugin must not
advance the owner itself; the Host-only `input_progress` handle never crosses
the interface.

This is **volatile** progress. A clean stop/start of the same instance retains
its handled prefix, but replacement or process failure is not persistent
recovery. It cannot satisfy a source that requires persistent subscribers, and
it does not make external effects atomic. Only continuous models and `Handled`
reactions can use this tracker: not sources, services, reactions that complete
on acceptance, steps of a transaction model (Chapter 14) or delivery reactions
(Chapter 21).

**Summary.** Stockroom's alert reaction uses a `DeliveryRunner` that saves each
reorder and the operation's completion in one transaction, so a stop and start
of the reaction, or a restart of Stockroom, resumes at the first unfinished
operation and never saves a reorder twice. "Handled" in general means the
reaction finished its declared work, which can be volatile. A handler for an
external destination needs the destination's confirmation and idempotency,
keyed on the runner's stable operation ID. The next chapter keeps a whole
SQLite transaction together through the query.

### 14. Preserve transactions

Suppose a warehouse transfer decrements one bin and increments another in one
database commit. A query that sums the bins should never publish the total in
between, with one change applied and the other not. This chapter distinguishes
a source transaction, a processing transaction, and a shared producer and
journal commit. At the end of this chapter you will have saved two low-stock
products in one edit and watched them reach the reaction as one query output,
and you will know how several processing steps commit together.

#### Observe the source transaction in Stockroom

Start the persistent lesson on a new directory:

```sh
cargo run --locked --features persistence -- --state ./state/batch
```

Then save, in one edit, an `inventory.json` in which two products are below
their minimum:

```json
[
  {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"},
  {"sku": "nuts", "quantity": 1, "minimum": 4, "warehouse": "west"}
]
```

The file synchronization step sends both changes as one `/api/sql` request,
which the source runs as one SQL transaction. The source captures it as one
complete source transaction, and the query applies both products and publishes
one output with both rows:

```text
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3},{"sku":"nuts","quantity":1}]
```

One `Saved reorder changes through query sequence …` line means one query
output, although its batch holds two reorder operations, which the
`DeliveryRunner` completes one at a time: a whole source transaction and a
whole reaction batch are different boundaries. Use the transaction limits in
`persistence.rs` when you adapt the file to a larger inventory. Restore
`inventory.json` to the single product at quantity 8 when you are done.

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

To use this code in your application, add `bytes = "1"` to your
`[dependencies]`. Call `commit` only when the source commit is already known.
`into_envelope` publishes the resulting group; replay uses
`into_replay_envelope`. The complete transaction is one graph-change envelope:
graph-change operations plus the transaction-completeness metadata, not one
special payload record or independently acknowledged row envelopes.

If the source owns the database transaction, use `prepare` instead. The
`PreparedSourceTransaction` is inert: store its encoded bytes in the **same
source transaction** as the business changes, commit that transaction, and
only then call `confirm_committed`. A prepared value deliberately has no
publication API. On recovery, `SourceTransactionCodec::decode_committed`
validates a stored committed frame.

Bound count, complete encoded size, and assembly duration. Enforce the deadline
while waiting for source rows, for example by awaiting each row with
`tokio::time::timeout_at(group.deadline(), …)`; a check on the next `push`
cannot notice a source that stalls forever. A rejected change poisons the
entire assembly, including its previously accepted prefix.

Transaction IDs and opaque source positions have
[size limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits) that include framing and identity, not just row
payloads.

#### Configure the receiving query

Set `QueryExecutionSettings.source_transactions` to the accepted limits.
The input still uses the standard graph-change schema. Transaction mode requires
the `drasi.source-transaction.v1` completeness metadata as well as
validating the operations and limits; matching data schemas alone do not prove
that a database transaction is complete. The receiving query requires atomic
publication on a persistent state store: on the in-memory store the query
plugin refuses the setting with `complete source transactions require atomic
publication on a persistent store`.

All changes in a source group update query state and results in one processing
transaction. Input progress cannot advance through half of the group.
Changing admission limits to accommodate a larger group is different from
changing the grouped processing semantics.

A plain envelope batch, middleware expansion, or row-wise bootstrap
does not acquire this contract automatically.

#### Run several processing steps in one transaction

For a linear sequence of opt-in transformations, use `TransactionModel`:

```text
input -> [ decode -> normalize -> update application state ] -> output
          one transaction owner; no internal pipes
```

A `TransactionModelDefinition` gives the graph/component/output identity,
outbox capacity, and ordered `TransactionStepDefinition` values. Each step has
a name unique among the steps, a stable ID that selects its stored data, an
implementation identity, a configuration version and a configuration.

For example, the decoder and parser from Chapter 5 can be registered through
`TransactionalContinuousModelRegistry::standard` and configured as two
`drasi.continuous-model/transactional-middleware` steps. Construction takes:

<!-- illustration: transaction-container -->
```rust
let model = TransactionModel::new(
    definition,
    registry,
    state_store,
)
.await?;
```

Here `definition` is the linear-step definition, `registry` is an
`Arc<TransactionalContinuousModelRegistry>`, and `state_store` is a complete
persistent state store. The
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
lifecycle, timer, or worker hooks. Use configuration-only participants
whose mutable state is entirely in the supplied context. External effects and
background work belong outside this transaction.

The linear container requires persistent atomic storage and durable acknowledged
outputs. It is not an in-memory replacement for graph composition.
Query processing uses a complete query body with its full index bundle, not
a query squeezed into the restricted step-state interface. Containers cannot
be nested, and branches are not a linear transaction.

#### Commit a producer and its journals together

Separate-store output journals use the handoff and replay receipts from
Chapter 12. `SharedStorageGroup` is an opt-in alternative for one built-in
producer and its outgoing QoS journals that share one transaction of the
producer's state store:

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
is the producer's state store resource (`ResourcePurpose::StateStore`).
Create channels through the group and declare them as resources with a
dependency on that same group.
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

Quiescing a healthy producer lets its journals keep draining. If processing is
interrupted in the middle of a commit, or a commit's result is lost, the whole
group is **fenced**: it refuses all further work until it has been cleaned up
and rebuilt from storage. A subscriber that reconnects never sees a
half-finished progress change, because each journal subscriber acknowledges
what it has processed.

**Boundary:** a shared commit covers the local producer and participating
journals. Cross-instance delivery, external effects and subscriber visibility
remain separate responsibilities.

**Summary.** Stockroom's file edits reach SQLite as one transaction each, the
source captures each as one complete source transaction, and the query applies
it whole and publishes one output, so two products saved together arrive as
one batch. Preserve the boundary that matters: one known source commit, one
linear processing transaction, or one producer and journal transaction. None
of them is a graph-wide transaction. The capstone puts every boundary of this
part under a crash.

### 15. Capstone: a recoverable Stockroom

Complete the application by crashing it at the worst moment: after the query
committed an alert and the journal kept it, but before the reaction handled
it. This is the interval a simple "save query rows and restart" design misses.
At the end of this chapter you will have killed Stockroom with an alert
pending, restarted it, and seen the alert handled exactly once.

#### Run the complete retained application

Start with the product at quantity 8 and a new directory, holding alerts as
in [Chapter 12](#keep-an-alert-across-a-restart):

```sh
cargo run --locked --features persistence -- --state ./state/crash --hold-alerts
```

Lower bolts to 3, save, and wait for
`Alert retained but not handled. Restart without --hold-alerts to complete it.`
This time don't use Ctrl-C. From a second terminal, kill the process, so that
nothing gets the chance to clean up:

```sh
kill -9 $(pgrep -f 'state/crash')
```

Then restart without the hold option, with the same directory and the file
unchanged:

```sh
cargo run --locked --features persistence -- --state ./state/crash
```

```text
Starting persistent Stockroom in ./state/crash.
Recovery requirement for alerts: met across 3 components.
Saved reorders: []
Pending alerts in the output journal at open: 1.
Ready. Watching inventory.json; save changes and press Ctrl-C to stop.
Saved reorder changes through query sequence 1.
Saved reorders: [{"sku":"bolts","quantity":3}]
```

The killed process ran no cleanup, yet nothing was lost. The query had
committed its low-stock row, the journal kept the alert the reaction had not
handled, and the reaction's `DeliveryRunner` saves it once. The file
synchronization step submits nothing: the alert came from the journal, not
from a second run of the query.

Stop and reopen once more. With the alert handled, Stockroom prints
`No pending alerts in the output journal at open.` and waits for new edits.
Restock the product and confirm `Saved reorders: []` after completion: the
reaction's saved state shows the reorder removed, which an empty query result
alone would not prove.

This is a crash of the process, not of the operating system or the disk: with
sync writes off (Chapter 10), an operating-system crash or a power loss can
lose the last commits. Stockroom makes no remote replenishment request; an
external destination still needs the confirmation protocol of Chapter 13.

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
graph-change operations plus completeness metadata. The receiving query is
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

Each of these boundaries belongs to one owner, and none maps every source
counter to every output. To decide that all work is finished, stop new input,
account for scheduled work, and read each owner's own progress, as the next
section's APIs give it; quiet output alone proves nothing.

#### Explain every successful return

The application has several independently meaningful successes:

| Return or observation | Meaning |
|---|---|
| SQLite transaction completion | The product changes and source-journal entry committed together |
| Query checkpoint and result position | Query processing committed through that input |
| Outgoing journal acceptance | Query output is retained for its required subscriber |
| Transactional handler completion | Business state and that operation's completion committed together |
| Reaction batch completion | Every operation in that delivered batch completed |
| Configuration receipt (Part IV) | A definition and its identities were accepted, not necessarily constructed or started; durability depends on the store |
| Awaited shutdown | The reported owners completed cleanup; it is not retroactive proof of every business effect |

This table is also the basis of the application's external API. An endpoint
that returns after admission should promise admission. If it promises completed
replenishment, it must wait for or expose a way to establish that later boundary.

#### Test the failure windows that matter

Run the capstone's tests in your copied project. The first closes and
reconstructs the same SQLite source, query, journal and alert reaction around
a held alert, including a reopen that submits no new input; the second runs
every test of the persistent lesson:

```sh
cargo test --locked --features persistence held_alert_recovers
cargo test --locked --features persistence persistence::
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
| Configuration acceptance is uncertain (Part IV) | The same request identity resolves the accepted revision |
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

When Stockroom cannot resume, first capture what it has before you change
anything, and work out which owner still owes work:

- the desired revision, each component's generation and lifecycle, and the
  retained error causes: `graph_info` and `inspect_graph`
  ([Chapter 8](#8-observe-and-diagnose-the-application));
- the query's progress: `continuous_model_progress_metrics` (Chapter 8);
- the journal's pending alerts: `QosChannel::progress()`, whose `accepted`
  less the subscriber's `processed` is the count Stockroom prints at open;
- the reaction's completed deliveries: `DeliveryRunner::progress()`.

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

**Summary.** The persistent Stockroom survives a crash between any two steps:
every product change that SQLite commits reaches the saved reorders exactly
once, as its recovery requirement states and the graph checks at every start.
Each owner keeps its own state until the next one has committed: the source's
journal until the query commits, the query's outbox until the journal accepts,
and the journal until the reaction's runner completes. Keep the state
directory, instance ID and component IDs, and give external effects their own
protocol; that is the basis for extending the application without weakening
its guarantees.

## Part IV - Build a deployable application

This part makes Stockroom deployable. It builds Stockroom's components from
factories, saves its configuration in an encrypted store and reopens it,
changes the configuration while Stockroom runs, and loads plugins from
libraries or runs them in a separate process. The managed lesson,
`--features management -- managed ...`, keeps its configuration across
restarts and rebuilds its in-memory query from the file. An application whose
components are fixed in code doesn't need saved configuration and can go on
to Part V.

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
builds the alert reaction, which keeps the in-memory result view and reports
`Handled`. The query uses the query plugin's
factory: the lesson registers the plugin's factories with
`plugin.register_factories`, so the query's kind, `drasi.continuous-model/query`, is
available by name.

Run `cargo test --locked --features management configuration_reopens` to build
and exercise this path before changing it. The test seeds the instance from a
graph definition, closes it, opens it again without seeding, and verifies that
the query plugin accepts a changed query text as a planned update. It also
renames a source and verifies that the name and its assigned UUID survive
reopening. A factory that can build a component can't necessarily change a
running one; Chapter 18 shows how a change is planned. Chapter 17 runs the
saved-configuration path interactively.

#### Let the library assign component identities

An application should normally supply names and let DrasiLib allocate UUIDs.
The instance's `allow_external_component_ids` option is false by default and
cannot be changed by a component or a creation request. The direct-object
lessons opted in only because those objects already had IDs.

A graph definition names each component and usually leaves its ID out:
DrasiLib allocates the IDs when it compiles the definition (Chapter 17). An
entry may also give its own `id`; for a component the instance does not have
yet, that needs the instance to accept chosen IDs
(`instance.allowExternalComponentIds` in the definition, or the builder's
`with_allow_external_component_ids(true)`), which cannot change once the
instance is seeded. DrasiLib matches the entries of a definition you apply to
the current components by `id`, then by name. So, in a definition, renaming
an entry that has an `id` keeps the component; renaming an entry without one
removes the old component, with its data, and adds a new one.
`rename_component_by_id` always keeps the component. For a batch built in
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
then gets an ID derived from what makes it the same component, a hash of:

- the instance ID;
- its name and its kind;
- the state fingerprint its factory declares, with its version: the settings
  its stored data depends on (see
  [Implement a component factory](#implement-a-component-factory) below);
- the IDs of its producers; connections that carry a component's output back
  upstream, and control relationships (Chapter 7), are left out, so the
  derivation never loops;
- the name and kind of each store it is bound to.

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

The option only chooses how a new component's ID is allocated: the components
of a persistent configuration store keep their stored IDs, and an export
(Chapter 17) writes a predictable ID only when you ask it for every ID
(`ExportOptions::exact()`). With it, a component whose state fingerprint has
not changed gets its ID back on every start and finds its data again, whether
it joins in the same change as its producers or after them. One
whose state fingerprint changed is a new component with a new ID, and so is
every component that reads it, because a producer's ID is part of its
subscribers' IDs. The data the old IDs held in a persistent state store is
pruned at the next start ([Chapter 17](#prune-data-no-component-owns)).

A component that keeps data in a persistent store requires
`stableComponentIds`: its ID must stay the same across restarts. That is
asked of the component's **scope**, the configuration store and host it runs
under ([Scope requirements](../../../docs/reference/capabilities.md#scope-requirements)).
A component that keeps external state keyed by its ID, such as a PostgreSQL
source that manages its replication slot, requires it too. A persistent
configuration store provides it, predictable component IDs provide it, and an
authored `id` provides it for one component. Without any of them, the
definition is refused at the setting that places the component's data,
usually its `stateStore` (Chapter 17), and the refusal names those three ways
out and, for data in a persistent store, a fourth: keeping the component on a
store without persistence.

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

Before any constructor runs, the configuration owner (Chapter 17) stores the
assigned IDs, names and references, with a receipt for the request. A retry
of the same request (Chapter 17) returns the original assignments, even if a
component has since been deleted; it doesn't create the component again. A
new component using an old name receives a new identity, unless predictable
component IDs derive the same one from the same facts. Factory code uses
`ConstructionContext.component_id` (below) rather than deriving an ID from a
name or hard-coding the first lesson's example UUID.

Names, IDs, stream names and data namespaces remain separate. The managed file
factory accepts the assigned ID and the stream DrasiLib names for its `out` port,
but continues emitting Product elements in the `inventory` dataset, including
after a component rename.

This lesson persists **configuration**, while rebuilding its query state from
the file. The `--state` lesson persists **processing and completion**. They
teach separate ownership choices; enabling one does not silently enable the other.

#### Replace a constructor with a specification

Since Chapter 1, Stockroom's query has come from the query plugin's factory
and a specification; the new step is to look the factory up by its kind in a
`FactoryRegistry`, as a definition does, for `low-stock`:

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
the store's claims, so binding can check the query's requirements:

<!-- illustration: provider-resource -->
```rust
let handle = QueryStateStoreResource::handle(ResourcePurpose::StateStore, state_store.clone());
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

Every state store provides two **storage services**: `indexedState`, the
indexed structures a query keeps, and `keyValueState`, keyed values such as a
source's own state (Chapter 24 writes a store). `QueryStateStoreResource::handle`
carries the store's claims. When building a handle for a service over the
store yourself, attach `.with_claims(state_store_claims(state_store.as_ref()))`:
a handle over the store's indexed state needs its `indexedState` claim, and
the graph refuses a required service that the handle doesn't claim. The
query's `indexes` binding requires `indexedState`.

The factory path replaces the query a batch declares, rather than adding
another `low-stock` component; keep its stream and connections. Its results
reach the application only through the reactions connected to it.

Register each factory once, with `with_component_factories`, and reuse that
`Arc` when you add components later: another object for the same kind is not
the registered factory.

The implementation version identifies code. The configuration version identifies
the recipe shape. Neither is a record-schema version, component generation,
or logical output sequence.

#### Implement a component factory

A custom `ComponentFactory` follows the same separation:

| Stage | Responsibility |
|---|---|
| Descriptor and schema discovery | Describe role, ports, implementation, configuration fields, and dependencies without I/O |
| Validation | Reject invalid configuration, scope, resource purposes and types, and cardinality before acquisition |
| Declaration | Declare, without I/O, the claims and relational facts the component will have, from its configuration and bound resources |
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
Keep configuration stable during processing. A component that can't describe
its settings keeps the default `configuration()`, which reports them as
unavailable; don't return an empty object, which would look like a complete
configuration.

A factory's `declare` also returns the configuration's **fingerprints**
(`Fingerprints`): a state fingerprint of the settings the component's stored
state depends on, and a runtime fingerprint of the settings its object is built
from. DrasiLib plans every change of a component from them; a setting in neither
is one a running object may take. A factory that returns none gets DrasiLib's
fallback, by which every change is a state change: the component is recreated.
Its state is rebuilt from a starting state (a rebootstrap) when its factory
can do that and the component takes one; otherwise it is erased (a reset). Being able to construct a component
does not mean that a running one can be changed. Chapter 18 plans and applies a
change to Stockroom's alert reaction.

The managed lesson's `FileFactory` reads its saved path and stream settings
and constructs the file source; `AlertFactory` constructs the in-memory view reaction with an
optional `label` setting.
An admission-backed source or transactional reaction follows the same pattern with
declared QoS or completion resources. Keep live handles out of serialized
configuration and save the recipes that reconstruct them.

#### Declare resource ownership and dependencies

A factory makes the resource model of
[Name resource owners before sharing them](#name-resource-owners-before-sharing-them)
discoverable and reconstructible. It states the resources it needs, such as
`ResourceRequirement::exactly_one::<T>` for one typed resource, and a resource
that depends on another declares it with `resource_dependency`. The graph
constructs prerequisites first and cleans up in reverse; a constructor
receives only the handles it declared. The persistent lesson's resources in
`persistence.rs` show the declarations in a batch: the progress resource, the
state store, the secret store and the output journal. Appendix B lists the
resource APIs, such as `ResourceConstructor::construct_with_dependencies` and
`ManagementResourceResolver::resolve_with_dependencies`.

#### Resolve credentials and secrets explicitly

A secret is a named value, such as a database password. Credentials are what
a component presents to an external system, issued for one request, such as
a token for a host name and scope. Both come from resource plugins, which the
host constructs and binds to the graph as resources:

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
requires `drasi-host-sdk` and `drasi-secret-store-file`; to use it in your
application, add `drasi-secret-store-file` to `[dependencies]`.

Register the plugins statically, construct named resource instances, and give
the resulting resolver to the managed host:

<!-- illustration: provider-instances -->
```rust
use drasi_secret_store_file::FILE_KIND;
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
    ProviderSelector::new(FILE_KIND, 1)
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

A plugin component (Part V) receives credentials through an optional
`identity` dependency of concrete type
`drasi_host_sdk::plugins::IdentityResource`; another `Identity`
resource is not interchangeable. Declare it with an `identity` entry that names
the provider and an optional fixed context:

```json
{"kind": "identityProvider", "provider": "warehouse-identity", "context": {"audience": "warehouse"}}
```

The fixed context overrides properties that the component supplies.
The factory declares how the component receives credentials:

| Factory declares | The component receives |
|---|---|
| `HostServices::activation_credentials` | Credentials for its configured hostname and port on every start and on an erasing dispose, through `drasi_plugin_sdk::StartContext::credentials()` |
| `HostServices::credentials` | A `CredentialService` in `ServiceBindings::credentials`, for requests with its own bounded context from start until stop completes, and during an erasing dispose |

`HostServices` and `ServiceBindings` are the plugin SDK's
([Declare host services](#declare-host-services) in Chapter 20, and
[Write an identity provider](#write-an-identity-provider) in Chapter 24). The
stored-procedure reactions and the PostgreSQL, MySQL and SQL Server sources,
for example, declare start-time credentials for their configured endpoint. A
long-running component refreshes an expiring token through the service
instead, as the SQL Server source does before each later connection,
including its paired snapshots:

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

Each `DrasiLib` has one **configuration owner**: the part of the instance that
accepts every configuration change, stores it, and makes the running graph
match it. That is true of the first in-memory Stockroom too. The default
private memory store forgets the configuration when the instance is
destroyed. Supplying a durable store makes the accepted definitions and UUID
assignments survive reopening; it doesn't change who owns configuration.

Describe a saved application with a graph definition ([Chapter
9](#9-connect-external-systems)): one YAML document that names each component,
the kind that builds it, its settings and what it reads. DrasiLib compiles it
with the registered factories and allocates the IDs, ports, streams and
connections itself. A new instance is seeded from a definition; an existing
instance applies one as its new desired state (Chapter 18). Code can also add
components without a whole definition: `create_component` takes one definition
entry (`ComponentDefinition { section, name, entry }`), and
`create_managed_component` does the same with an explicit revision and request
ID. The entry's name must be new, but its inputs and stores may name
components the instance already has. Code that builds specifications itself
uses `create_components` for a process-local batch and
`create_managed_components` for reconstructible recipes with an explicit
revision and request ID. A missing factory can leave an accepted declaration
waiting, and a constructor can fail after acceptance. Acceptance is not
readiness.

#### Run a saved configuration

Create a private 32-byte configuration key once:

```sh
cargo run --locked -- keygen stockroom.key
```

`keygen` uses the operating system's cryptographic random generator, creates
the file exclusively, and refuses to overwrite an existing key. Unix files
are created with owner-only permissions. On Windows, use a directory restricted
to your account; these steps are untested on Windows.
The key file is ignored by the starter's Git rules. Preserve it outside version
control and with your backups.

With the original product at quantity 8:

```sh
cargo run --locked --features management -- managed ./state/managed stockroom.key 10
```

The optional argument is named `threshold`. It sets one **global query threshold**
of 10 in place of each product's `minimum` for this managed query; it leaves
the input file's minimum fields unchanged. Quantity 8 now appears in the
low-stock view:

```text
Starting managed Stockroom.
low-stock: [{"quantity":8,"sku":"bolts"}]
Ready at saved configuration revision 1. Edit inventory.json; Ctrl-C stops.
```

Stop with Ctrl-C, then omit the threshold:

```sh
cargo run --locked --features management -- managed ./state/managed stockroom.key
```

Stockroom prints the same three lines. The threshold is still 10, and the
configuration revision is still 1: the accepted definition was restored, not
a newly generated startup default. Supplying the accepted threshold again is
harmless. A different threshold stops the lesson with an explanation, because
the stored configuration wins, and the builder would otherwise ignore the new
threshold without telling you:

```text
Starting managed Stockroom.
Stockroom: this lesson preserves the saved query; use its accepted threshold or a new configuration directory
```

Don't use a different threshold to update an existing deployment.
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

A value can also be a reference that DrasiLib resolves at every start.
`${env:NAME}` reads an environment variable. `${param:NAME}` reads a parameter
the definition declares under `parameters`: its value comes from
`DrasiLibBuilder::with_parameters` for this run, otherwise from the
environment variable the declaration names, otherwise from its default; an
undeclared reference, and a value given for an undeclared parameter, are
refused. `${secret:NAME}` reads a value from the secret store the definition
declares under `secretStores` (`${secret:<store>/NAME}` when it declares
several). `make_values_permanent` stores the values of the parameter and
environment references you select as literals, in one recorded configuration
change ([Accept a revision, then reconcile it](#accept-a-revision-then-reconcile-it));
it never selects a secret.

A component the program builds itself is declared with
`kind: drasi.<role>/application`, its inputs and graph settings, and the
program supplies its constructor by name with `with_application_component`;
DrasiLib calls the constructor with the ID, streams and resources it assigned
(Chapter 12's views are built this way).

Read a document with `GraphDefinition::from_yaml` or `from_path` (the
`GraphDefinitionExt` trait), write one with `to_yaml`, and get the JSON Schema
of every kind registered with an instance from `definition_schema`.

`export_definition` writes the instance's current configuration back as a
definition. It keeps every structural field the author wrote, even one equal
to its default, such as an input's `initialState: true`, so a definition you
export, edit and apply again changes only what you edited. It writes no
generated component, derived setting, port or stream that is the default, or
secret value. It refuses, listing every item, a configuration that holds
something a definition can't say: a component supplied as a built object, a
custom resource entry or an external pipe; so Chapter 1's Stockroom, built
from objects, can't be exported. A program that runs other people's
definitions, such as Drasi Server, can add components of its own: it declares
itself with `DrasiLibBuilder::with_host_owner`, changes its components with
`DrasiLib::apply_host_change`, and an export leaves them out.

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
resource selection, credentials, and the checks on recovery domains
([Chapter 18](#preserve-recovery-domains)). Wrapping another resolver must
preserve those checks.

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
persistence. The starter's `management` feature selects it, an optional
dependency in its `Cargo.toml`:

```toml
drasi-config-store-redb = { path = "../drasi-core/components/config_stores/redb", optional = true }
```

Open `RedbConfigurationStore::new(path, key)` with an externally supplied
32-byte key and pass it to the builder; `new_with_options(path, key, options)`
also takes `ConfigurationStoreOptions` (below). Retain the key outside the database and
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
creation-time names. For a single entry, a
`ComponentDefinition { section, name, entry }` whose `entry.id` is `None`
requests assignment. An explicit `id` for a new component is allowed only if the
instance accepts chosen IDs. For mixed changes, `apply_configuration` accepts a
`ConfigurationRequest` containing new additions and optionally a replacement
definition for existing members.

Use `apply_definition` to move an existing instance to a changed definition.
DrasiLib matches the definition's components with the current ones by `id`,
then by name, diffs the two and records one configuration change: a component
the definition omits is removed, with everything it holds; a new one is
created; and a changed component is updated by the plan its fingerprints give,
as Chapter 18 shows.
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

This helper applies a definition and waits for a reconciliation pass:

<!-- illustration: apply-configuration -->
```rust
async fn apply_and_reconcile(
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

`apply_desired_state` is the lower-level equivalent of `apply_definition` for
a whole `DesiredInstance`. The caller should obtain a new request ID with
`new_configuration_request_id`, persist that ID with the intended request,
and use the current `desired_configuration().revision` as the expected
revision. Retry an uncertain submission with the same ID and identical content.
Use `configuration_receipt` to resolve the recorded outcome.

Every accepted request, through whichever call it arrives, is recorded as one
**configuration change**: the components, connections and resources it added,
updated and removed, the plan of each update, and its directives. The store
writes it to its journal in the same commit as the new revision, so each
revision has exactly one entry, and `configuration_changes(after_revision)`
returns the entries after a revision. A request that changes nothing and carries
no directive keeps its revision. The memory store keeps only the latest entries
([how
many](../../../docs/reference/managed-configuration.md#the-configuration-change-journal));
the redb store keeps all of them. To act on configuration changes inside the
graph, add the `drasi.source/configuration-changes` source. It reads the
journal, keeps no copy of the configuration, and publishes each change as one
change set numbered by its revision. A subscriber that takes a starting state
begins with the committed configuration, then follows each change after it:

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

The interactive managed CLI submits nothing itself: the builder seeds the store
in one request of its own, and only while the store holds no configuration.
After an uncertain start, reopen without a threshold and inspect the accepted
definition before you change anything. A service that must retry unattended
should persist each request ID and payload before submitting it, as this
API-level example assumes.

A missing factory, busy socket, or unavailable database can leave a durable
accepted definition that has not converged. Preserve it while repairing the
dependency and reconciling. Register the missing factory with
`register_component_factory`; the declarations waiting for its kind resume.

Reusing a request ID with different content is an error. A revision mismatch protects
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

Every `DrasiLib` method that changes components goes through the
configuration owner: create components through the creation APIs, rename
through `rename_component_by_id` (or a definition whose entry keeps its `id`),
and update them through the configuration APIs. `graph_control()` lets you
inspect the graph and start or stop components, but it refuses topology
changes (`managed configuration must be changed …`); make those through the
configuration APIs.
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
longer has. It also lists the external state each kind keeps outside the
graph, such as a PostgreSQL source's replication slot, by asking a live
component of the same kind, and erases an orphan's external state the way deleting its component
would; an orphan whose kind no live component can list is reported as
unreachable ([Chapter 20](#implement-the-lifecycle-and-erasure) shows the
plugin side). Startup never waits for it.

Each persistent store keeps this instance's owner record: every component and
generated resource the instance has had there. Only an owner that the record
names and the configuration no longer has is an orphan, so another instance's
data in a shared store is never touched. Data that still owes work is kept and
reported at every start rather than erased: an admission journal with writes
its subscriber has not completed, and delivery progress with a delivery not
yet confirmed. To give up such work deliberately, remove the component with a
request that carries the `retire` directive
([Authorize intentional abandonment separately](#authorize-intentional-abandonment-separately)
in Chapter 18); data already kept this way stays, reported at every start. A
store that cannot list what it holds is reported, and nothing in it is
pruned.

`DrasiLib::pruning_status` reports what the latest run found and did: what each
store could list, and each orphan with what happened to it.
`pruning_updates` follows the run as it advances. An owner leaves the record
only when nothing of it is left, so a run interrupted by a crash resumes at the
next start. Shutdown stops an unfinished run, and waits until it and the task
that keeps the owner record have ended, so nothing touches a store once
`shutdown` returns; the next start resumes the run.

#### Keep configuration history intentional

Named snapshots save, load and restore desired configurations:
`snapshot_desired_configuration(name)` stores the committed configuration as an
immutable snapshot, `load_configuration_snapshot(name)` reads one, and
`restore_configuration_snapshot(name, expected_revision, request_id)` accepts
it as the whole desired configuration, as `apply_desired_state` does.
Restoration submits a new configuration revision; it does **not** roll query
state or external effects back to the snapshot's date.

`list_configuration_snapshots(after, limit)` returns bounded pages.
`delete_configuration_snapshot(name, expected_revision)` protects against
deleting a different saved revision. Deleting a snapshot changes neither the
current application nor its processing state. There is no automatic age policy.

The redb store's default retains request receipts indefinitely. For bounded
history, open it with `RedbConfigurationStore::new_with_options(path, key,
options)`, where `ConfigurationStoreOptions::receipt_batch_capacity` enables
receipt expiry by batch. Use store-generated request IDs, retain each one for retries,
and understand the boundary: generating an ID for a new batch can expire the
entire previous full batch, including unused IDs from it.

An expired receipt means the outcome is no longer retained, not that the
operation failed. Once a batch has accepted as many requests as it holds, any
further request with an ID from that batch is refused; ask for a new request
ID, which starts the next batch and expires the full one. A request with an
expired ID, or one the store didn't generate, is refused rather than treated
as new. Enabling this policy on an
existing store expires its older receipts and changes reopen requirements.
Choose it deliberately rather than treating it as harmless garbage collection.

#### Rotate configuration keys safely

`RedbConfigurationStore::rotate_key` re-encrypts live definitions, the change
journal, snapshots, receipts and policy metadata atomically. Provision and retain the replacement
key externally before starting. Close every configuration session first,
normally by awaiting all owning instances' shutdown.

If a commit is uncertain, the store fences writes. Keep both keys and reopen
to determine which one is active before proceeding. Cancelling the caller
does not detach the underlying storage operation.

Rotation can require substantial temporary disk space. It does not erase old
free pages, backups, or filesystem snapshots. Protect those copies separately;
key rotation is not secure erasure.

<a id="declare-shared-progress-and-composed-bootstrap-resources"></a>

#### Host profile: progress resources and graph bootstrap

The following Host SDK and Server configuration extends the managed lesson to
the multi-input protocols of [Chapter 11](#11-join-snapshots-to-live-input);
the file-backed lesson doesn't need it.

Each query's progress owner is a `Checkpoint` resource with a `sourceProgress`
entry for its query component,
`{"kind":"sourceProgress","component":<query>,"stateStore":<that query's state store resource>}`,
with that state store resource as its only dependency. It contains an already
assigned component UUID, not a name selector, and declares the durability its
query's state store resource declares. Bind it to the query's `source_progress`. A
source that keeps progress reads its own port view instead: the graph keeps it
from the progress of every query it serves, and the source's `source_progress`
binding names the state store resource that keeps the view across a crash. The
binding is optional unless the source requires it: the SQLite journal source
requires it and its `persistence`, and a definition without it is refused.
Eligible standalone continuous models and `Handled` reactions instead use their own
`input_progress` slot.

In Host SDK and Server definitions, bootstrap data travels over graph edges;
a definition has no bootstrap resource recipe (code can attach a
`QueryBootstrapResource`, Chapter 11). A provider is a node with the
`BootstrapProvider` role and one `snapshot` output. Every loaded source has a
`bootstrap` input and a `snapshot` output. A query has a `bootstrap` input and
a `snapshot` output, which serves its committed results to downstream queries.
For one query to initialize from inventory and an HTTP catalog, connect each
provider to its source's `bootstrap` input and each source's output to the
query; each data edge also carries that source's starting state:

```text
inventory-bootstrap.snapshot -> inventory.bootstrap
catalog-bootstrap.snapshot   -> catalog.bootstrap
inventory.out                -> low-stock.in
catalog.out                  -> low-stock.in
```

The query sends one bootstrap request to each source it reads. Each
source relays the request to its provider and returns the records only to the
requesting query. A loaded source hands over exactly the watermarks its provider
reports. A paired database provider reports positions in its source's output,
so the query skips live changes its snapshot covers. An unpaired provider such
as `drasi.bootstrap-provider/http` reports none, so the catalog snapshot gives
no handover boundary; keep catalog changes quiet until the query has loaded.
An unpaired provider that reports watermarks or completion state must list,
under its `source_progress` dependency, the progress resource of every query
it serves. A paired provider has no such dependency; it uses the requesting
query's owner from its source.

A query can instead use one local provider. Connect it directly to the query's
`bootstrap` input, or name it in a declared query's `bootstrapProvider` field
(`QueryConfig`); that field references a provider component and is unrelated to
the `bootstrap` field a source's entry uses for its own provider. The query then
never asks its inputs for bootstrap data, and the inputs still need their data
connections. A local provider must be unpaired. A provider that serves a
source's element namespace, such as the HTTP snapshot, serves the single source
its query reads, so for the two-source query above its edge fails to bind; use
one provider per source instead.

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
| Source `source_progress` | Required: the state store resource, providing `persistence`, that keeps the source's port view |
| Paired provider node | No progress dependency of its own; it serves each session with the requesting query's owner from its source |
| Provider `snapshot` -> source `bootstrap` | The one paired provider for this source |
| Source `out` -> query `in` | The data edge of each subscribing query, which also carries its starting state |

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
deployments; they are not a general database-access API.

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

The webhook's configuration names `outputs`, which maps the input's label,
`low-stock`, to the component and port it reads; the label names the output
in the webhook's default URL. `outputs` is a derived setting: DrasiLib fills
it from a definition's inputs and refuses a definition that writes it. A host
that builds a configuration outside a definition, as this one does, supplies
it itself
([the HTTP reaction's configuration](../../../components/reactions/http/CONFIGURATION.md)).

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

Run the test that saves, reopens and changes the managed configuration:

```sh
cargo test --locked --features management configuration_reopens -- --nocapture
```

The test renames the source, closes and reopens the configuration store, and
checks that both the new name and the original UUID are restored. It then
checks that a raw graph mutation is refused, applies a changed query text as
a changed definition, and prints the plan DrasiLib accepted for it:

```text
Query text change: low-stock gets a Recreate update with Reset data.
```

Renaming changes only the saved name. It makes a new configuration revision,
but the component keeps its object, ID, settings and data. The query-text
change is planned from the query factory's fingerprints: the text is part of
the query's state, so the query is recreated. The query plugin's factory can
rebuild state, but the file source gives no starting state to rebuild it
from, so the query is **reset**: its state is discarded without a snapshot,
and its input journals are re-read from their retained start. Its input is a
`bounded` pipe, which keeps no journal, so the query starts empty and follows
only later changes: a product that doesn't change again stays out of its
answer. The `alerts` view, which takes changes only, keeps the rows it
already had. A query whose inputs give a starting state is rebootstrapped
instead. Read this test in [managed.rs](stockroom/src/managed.rs).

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

`declare` only computes values; it must not perform I/O. The reaction has no
other setting. If it had one, that setting would be in the runtime
fingerprint, so changing it would keep the reaction's data: the graph would
replace the object, or, while the reaction runs, make the change across a
stop, the cheapest boundary a runtime change allows. `live_update_modes` names
the boundary a running reaction takes changes at; the graph uses it when the
object is running and cannot be asked.

The reaction assesses and applies a change through `ComponentManagement`,
which it returns from its `management()` and `management_mut()` methods. Its
`assess` answers when the graph can ask the object, while it is not running: it
takes a label change at a pause and refuses any other. The answer may only lower the boundary within the class the
fingerprints give; it never changes what happens to the data. The
`alert_plan_takes_only_label_changes_in_place` test checks both outcomes. A
plugin does the same with `PluginManagement`
([Chapter 20](#take-a-change-while-the-component-runs)).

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
```

Before it applies the change, the test previews it. `preview_definition`
computes the change as `apply_definition` would, without committing it, and
returns the `ConfigurationChange`; each component update in its `operations`
carries its plan:

<!-- excerpt: stockroom/src/managed.rs#preview-relabel -->
```rust
let preview = core
    .preview_definition(&definition, &ApplyOptions::default())
    .await?;
for operation in &preview.operations {
    if let ConfigurationOperation::Updated {
        plan: Some(plan), ..
    } = operation
    {
        println!("Preview: {:?} update with {:?} data.", plan.mode, plan.data);
    }
}
```

Then it applies the definition:

<!-- excerpt: stockroom/src/managed.rs#apply-relabel -->
```rust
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
low-stock: [{"quantity":3,"sku":"bolts"}]
Preview: InPlace update with Preserve data.
Accepted revision 2: InPlace update with Preserve data.
The running reaction now reports label "reorder"; its generation is unchanged.
```

The first line is the reaction's view of the test's inventory, printed before
the change.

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
   component's current ones. A state change recreates the component: it is
   rebootstrapped when the factory rebuilds state and the component takes a
   starting state, else reset. A runtime change recreates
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
what the component guarantees as `Recreate`: the new object is declared again
and its edges are checked again. The HTTP reaction, for example, changes
`onPermanentFailure` only by replacement.

The plan's `data` field says what happens to the component's processing state.
The fingerprints decide it, and the live object never changes it:

| `data` | Planned for | What happens |
|---|---|---|
| `Preserve` | A runtime change, or a change of neither fingerprint | The component keeps its state |
| `Rebootstrap` | A state change, when the factory rebuilds state (`supports_state_reconstruction`) and the component takes a starting state, from a bootstrap provider or an input that gives one. Of plugin kinds, only a continuous model on the plugin SDK's stateful runtime and a query of the query plugin rebuild state | The new object rebuilds its state from a consistent snapshot of its inputs, then follows their changes |
| `Reset` | Any other state change, including one of a component with a bootstrap whose factory cannot rebuild state | The component is **reset**: its state is discarded without a snapshot. A factory that rebuilds state re-reads its input journals from their retained start; any other component starts empty and reads on from where it stopped, at the input positions the graph kept |

One more rule overrides a `Preserve` plan. A component that rebuilds its
state and keeps it on a memory store, such as the managed lesson's query on
`drasi.state-store/memory`, loses that state with its object, so any
recreation of it, including a `replace` directive, is planned as a
`Rebootstrap`, or a `Reset` when it takes no starting state, and cascades as
below.

A Reset of a factory that does not rebuild state itself disposes the old
object with `StateIntent::Erase`: it erases the component's own state (its
processing state in its store, a delivery reaction's business state, and any
external state its plugin keeps). It keeps what the graph holds for the
component: its input positions and delivery progress, its output sequence and
incarnation, its source progress, and its admission journal with the state
committed with it, so the new object reads on from where the old one stopped.
A factory that rebuilds state carries out the reset itself, and its input
journals are rewound to their retained start, as for a new subscriber; a
`bounded` pipe keeps no journal, so through one it too follows only later
changes. Only an update plan resets without a snapshot: a reset outside one,
such as a query's AutoReset of
[Chapter 10](#choose-recovery-policy-instead-of-hiding-corruption) or a
continuous model's `resetConfiguration`, always rebuilds from a bootstrap and
is refused without one. A Rebootstrap or Reset always uses `Recreate`. A change of
the resources a component is bound to, such as its store, is a state change,
and so is a change of the inputs of a component that rebuilds state from them.

Rebuilds cascade. When a change rebuilds a component's data, the same change
plans each subscriber whose factory rebuilds state as `Recreate` with
`Rebootstrap` (or `Reset` when it takes no starting state), and each other
subscriber that takes a starting state as `Recreate` with `Preserve`, all the
way downstream.
The plan crosses isolation boundaries (Chapter 19), but recreating a component
inside a running child instance stops its output: its first new output is
refused (`output sequence must strictly increase`), so its subscribers in both
instances receive nothing more. To change a component that runs in an
isolation group, replace it with a new component, under a new name, and
remove the old one in the same definition. A subscriber that takes changes only, such as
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
configuration APIs. A standalone `Graph` changes its topology with
`GraphControl::preview` and `reconcile` instead; see Appendix B.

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
not wait on the edge. In a graph definition, an input's `policy` sets the same
choices, for example `inputs: [{from: inventory, policy: {propagateFailure: true}}]`
([Connection policy](../../../docs/reference/graph-definition.md#connection-policy)).
Subscriber replacement does not automatically opt into rebind, and survival
without the relationship must be explicitly permitted.

`fence_producer_on_failure` is useful when continuing production after a
required subscriber fails would violate the application boundary. These policies
affect lifecycle and ownership; they do not repair a failed business action.

Operations on unrelated components run in parallel. An operation on a
component or resource that another operation is using waits for it or is
refused; issuing calls from several tasks doesn't change that.

#### Choose removal semantics

DrasiLib always removes with Reject: `remove_component` refuses to remove a
component that others depend on, a definition that omits a component removes
it, and a managed instance refuses raw graph mutations. A standalone `Graph`
chooses among four `RemovalPolicy` values, through
`DesiredMutation::RemoveComponents { selection, policy }` and
`Unbind { edge, policy }`:

| Policy | Intended result |
|---|---|
| Reject | Refuse a removal that breaks required relationships |
| Cascade | Include dependent components |
| Orphan | Keep only survivors whose policies permit the missing relationship |
| Drain | Require the supported outstanding work to reach its handling boundary |

No policy overrides unresolved persistent recovery obligations. A local empty
queue is insufficient drain evidence when a durable pipe or journal still
retains replayable or in-flight work.

To remove one source, continuous model or reaction by ID, call
`DrasiLib::remove_component(id, ComponentRemoval { .. })`
([Chapter 7](#7-own-the-runtime-lifecycle)): a component that others depend on
stays until its dependents are removed. Give
the request an `expected_revision` and a `request_id`: a request based on
outdated configuration is rejected, and a retry returns the original receipt.

Changing query text changes the query's state fingerprint, so the change
recreates the query, which is rebootstrapped or, without a starting state,
reset, and, through the cascade, its subscribers.
Moving a component to another store is a state change of that component. A
change of a shared resource's own settings can affect more than the component
directly named in the request: the resource resolver plans it, and a resolver
that cannot plan it refuses the request. The Host SDK's resolver plans a
changed `stateStores`, `secretStores` or `identityProviders` entry from the
change of the resource's fingerprints, as it plans a component's. A resource
takes no change in place, so every accepted change builds it again, and every
running component bound to it is recreated over the new one:

- a secret store or identity provider keeps no data, so its users keep
  theirs, whatever the change;
- a state store's `runtime` change, such as RocksDB's `memoryBudgetBytes`, or
  a change no fingerprint sees, keeps its users' data too;
- a state store's `state` change, such as its `path`, means its data no
  longer applies. Its users' state would be discarded, which changes their
  recovery domain, so the change is refused while they run. Only a request
  that removes them in the same change, with the `retire` directive, can make
  it
  ([Authorize intentional abandonment separately](#authorize-intentional-abandonment-separately)).

The resolver also plans changes to the readers of current outputs that a
reaction or continuous model uses (Chapter 21). A changed value behind an
unchanged secret or environment reference isn't a change of the entry. Preview
such a change first with `preview_definition`, as the relabel test does, and
read the plans it lists.

#### Preserve recovery domains

A recovery domain is the set of owners whose saved progress, state,
and output must remain consistent. Source admission receipts, query outboxes,
subscriber cursors, scheduled work, and reaction completion can all constrain
retirement.

Before old owners can be retired, their cleanup must finish, their pending work
must be resolved, and nothing may restart or reuse them while the change is
decided. A missing live handle is not evidence that disk state is empty.
Equal store paths are not evidence that two handles represent the same
domain.

#### Retire a managed durable path without discarding work

**Alternative.** This procedure applies when a deployment's durable processing,
like the capstone's, is built from managed factories and resources; the
`--state` lesson builds its components directly and has no retirement command.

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
| 3. Stop the instance | Await `core.stop()` successfully; verify the applied topology agrees with the previously accepted definition | Retirement needs stopped owners, not merely paused `next` calls |
| 4. Prepare the request | Read the current desired revision; save a new configuration request ID with the complete definition that removes the domain and all its users | Retry will identify this exact request, not a newly invented replacement |
| 5. Submit | Call `apply_definition(&definition, ApplyOptions { expected_revision, request_id, .. })` | DrasiLib holds the graph and the old owners' storage, journals, delivery and bootstrap so nothing can use them, and checks that their work is drained |
| 6. Resolve acceptance | Read the receipt/authoritative desired state, using the same request ID after uncertainty | A thrown error alone is not proof of rejection |
| 7. Reconcile known acceptance | Reconcile the accepted definition and inspect outcomes before restarting any surviving application paths | The removed objects can't be used again; no processing data is deleted behind your back |

DrasiLib checks the reaction's own delivery ledger and its storage cleanup; you
supply nothing. The management transition holds the real owners while it
commits the desired configuration and then reloads the store's state. If the store shows the new definition, the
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

**Alternative.** Query, bootstrap and delivery owners each decide their own
retirement: a stopped bootstrap provider stays frozen, and a reaction is
retired only once its delivery ledger and storage cleanup say so.

For intentional abandonment, give the `apply_definition` request removing the
domains the one-time `Directive::Retire` in its `ApplyOptions::directives`. It authorizes, at the
request's expected revision, abandoning the obligations of exactly the members
of every recovery domain the request changes; all of them must be absent from
the new definition. It needs a durable configuration store, and it is recorded
in the request's journaled change and receipt, never in the desired state, so
a retry of the same request carries it and a later request does not. It does
not reset, acknowledge, or delete stored processing data.

This authorization can't excuse failed cleanup, missing owners, or a
transaction whose outcome is unknown. Grant it only as a deliberate data-loss decision,
separate from startup error handling. Uncertain configuration acceptance retains retirement
ownership; only confirmed rejection permits resuming the old owners.

#### Escalate interruption without calling it recovery

**Alternative.** `GraphControl::force_cancel_components` interrupts the
selected components. The selection must include every component that uses the
same resources, and the report lists interruption and cleanup separately;
Stockroom's held mode uses it (Chapter 12).

Successful cleanup does not prove rollback, delivery completion, or repair of
the interrupted generation. Reconstruct a fresh owner and resolve its stored
progress before retiring pending work or changing bindings. Unreported opaque
resource sharing cannot be made safe by selecting matching component names.

A process boundary can contain failures a task boundary cannot; it still does
not turn forced termination into successful drain.

#### Export useful definitions

`export_definition` writes the stored configuration as a graph definition in
normal form, ready to seed another instance or to edit and apply again ([Chapter
17](#describe-the-application-as-a-graph-definition)). It keeps every structural
field the author wrote, an authored `initialState: true` included.
`ExportOptions::authored_ids()` also writes the `id`s the author gave, and
`ExportOptions::exact()` writes every component's `id` and `instance.id`; an
instance that reads such a document needs `instance.allowExternalComponentIds`
for the IDs it does not already have. Seeding an instance from an export and
exporting it again gives the same document. An export refuses, listing every
item, a configuration that holds something a definition can't say, such as a
component supplied as a built object.

`snapshot_configuration` and `snapshot_graph_configuration` expose the
available configuration and reconstruction information. For a reconstructible
export at the level below definitions, take the graph's snapshot,
`core.snapshot_graph_configuration().await?.graph_components`, and call its
`GraphConfigurationSnapshot::reconstructible_topology()`: it exports explicit
component, resource and pipe recipes with their original secret references,
and refuses opaque external bindings instead of inventing settings. Restore it
on a clean instance with the same factory registry and resource resolver.
`GraphSnapshot::select` exports a whole graph or subset, retaining explicit
boundary relationships and resource dependencies. Keep missing neighbors
explicit at the subset boundary.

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

Initialize the application's logging before loading any library. The Host
installs the application's logger in each library as the library loads, with the maximum log
level in effect at that moment; `drasi_host_sdk::plugins::set_max_log_level`
later changes the level of the process and of every loaded library. Stockroom
initializes logging before it builds the application.

Plugins talk to the Host through a C interface that the SDKs implement for
you; don't pass Rust objects between libraries yourself.

An error that crosses the library boundary keeps its message behind an
`error <code>:` prefix, where `<code>` is the ABI status (3, `FAILED`, for a
failed operation). The plugin SDK classifies the error inside the plugin with
`drasi_contracts::failure_kind`, and the Host restores the kind as a typed
cause: a `LifecycleError` from a lifecycle hook, otherwise a `ClassifiedError`.
It restores a reaction's delivery class as a typed `DeliveryFailure`, so a
reaction's failures are retried, stalled or skipped as described in
[Handle delivery failures](#handle-delivery-failures). Some errors are
classified differently from the same error in an in-process component; the
[failure kinds](../../../docs/reference/errors.md#failure-kinds) reference lists them.

A loaded library stays loaded until the process exits. A live update is planned from the
fingerprints the factory's `declare` returns; at a pause or stop boundary it
also needs the component's management, and a change the running object cannot
take recreates it. A panic inside a component operation damages
that object: stop and dispose still run, but only a replacement object
processes again. A panic in a worker unwinds only that task and does not damage
the object ([Keep background work owned](#keep-background-work-owned)). An
abort or memory fault in a library's code can terminate the process.

To use a loaded query plugin with DrasiLib's `Query` builder, pass its query
factory to `with_query_factory`:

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
`DrasiLibBuilder::with_plugins` does both from a `PluginRegistry` in one call,
together with its provider registry and management resources, wherever the
matching `with_*` method is not called.

#### Available integrations

Each component family is its own crate and library; build and load only
the libraries a graph uses. The
[component catalogue](../../../components/PLUGINS.md) shows how to build one
plugin's library and where to find it. A crate's `plugin()` definition can also be
linked statically with `drasi_host_sdk::plugins::PluginLibrary::from_definition`,
which validates it like a loaded library. Choose a factory by its identity and
supported mode, not by package name alone.

The [plugin catalogue](../../../docs/reference/plugins.md) lists every source,
bootstrap provider, continuous model and reaction with its kinds and ports,
[what each completes and recovers](../../../docs/reference/plugins.md#completion-and-recovery)
and [the setup each database needs](../../../docs/reference/plugins.md#database-setup);
each kind's claims are in
[Capabilities](../../../docs/reference/capabilities.md#standard-kinds).

Every reaction accepts standard graph changes from any source or continuous
model bound to it, a query included, without a query projection, and refuses scheduling
controls and recovery frames
([reaction input contract](../../../components/reactions/REACTION-INPUT.md)).
Every reaction plugin
also accepts `onPermanentFailure` (`stall` or `skip`); an application reaction
has no such setting and always stalls. A reaction's completion is `Handled` or
`Accepted` as defined in [Chapter 4](#4-maintain-an-application-view).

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
data schema ([Chapter 20](#publish-the-feeds-data-schema)) exposes it through
`DrasiLib::get_source_schema_by_name` and `graph_schema`.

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
  An entry that has an `id` can't move: remove its `id` to move it.
- When a child process stops unexpectedly, its components are reported failed
  in the parent's status, and the parent starts the child again and sends its
  share.

Only a host that can run child instances accepts `isolation`; elsewhere a
definition that uses it is refused at that field. Such a host gives its
builder an isolation host, `DrasiLibBuilder::with_isolation_host`, and a
temporary directory for the bridge sockets, `with_temporary_directory`.
`drasi-instance-host` supplies both: a hosting library and executable whose manifest names the instance, its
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
bounded local IPC and authenticated network transport. The bridge kinds are
DrasiLib's own infrastructure, `drasi-bridge`, not plugins: hosts such as
the Server and the instance host link them with `drasi_bridge::built_in()`,
and no plugin library supplies them.

| Profile | Successful delivery proves |
|---|---|
| Volatile | Acceptance into the bounded receiving queue |
| Durable | Receiver journal admission and its retry receipt committed at the selected failure scope |

Durable bridge handling is complete **at receiver admission**, not at completion
of the receiving query, subgraph, or external effect. The sender retains its
mapping and upstream obligation until that receipt is resolved and saved.
Timeout, disconnect, and a lost response leave uncertainty rather than proving
rejection.

Both peers must agree on link/endpoint identities, streams, schemas, limits, and
namespace policy. The link carries one graph-change format, used for source and
continuous model data alike, query results included, plus complete source
transactions. A query's result rows cross as nodes like any other. Arbitrary
plugin schemas, scheduled signals (event-local controls), and query
snapshot/progress recovery frames are not portable bridge input.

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

For data that flows to a child and back, stop order matters:

1. Stop sending to the child: hold the producers that feed it and the bridge
   to it.
2. Stop the child, but keep accepting what it sends back until it has sent
   everything.
3. Let the parent's receiving side finish, then hold its subscribers.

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
[bridge guide](../../../components/bridge/README.md)
provide manifest fields, resource recipes, and exact cut protocols, and the
[bridge design](../../../components/bridge/DESIGN.md) states what the bridge
guarantees at a process boundary and what it doesn't.

#### Exercise the process boundary

The instance host's process tests run the definition above. From the
`drasi-core` root on Linux or macOS:

```sh
cargo build --locked --lib -p drasi-source-counter -p drasi-continuous-model-arithmetic -p drasi-reaction-capture --features dynamic-plugin
DRASI_PLUGIN_DIR="$PWD/target/debug" cargo test --locked -p drasi-instance-host --test processes data_crosses_isolation_boundaries_and_follows_changes_moves_and_crashes -- --exact --test-threads=1
```

If you set `CARGO_TARGET_DIR`, point `DRASI_PLUGIN_DIR` at its `debug`
directory instead. The tests create private directories beneath `/tmp`, or
beneath `DRASI_INSTANCE_HOST_TEST_ROOT` when you set it; choose a short one, so
that the bridge socket paths beneath it stay within 100 bytes.
The test starts the host with counter records in the parent, the arithmetic
continuous model in the `gpu` group's child, and a capture reaction in the parent,
and checks that every captured value is 10 more than its input. It then
replaces the continuous model, inside the group, with a new one that adds 20
while the child keeps running, moves that model out of the group and into
another, kills the new child and stops the whole tree, checking after each
step that the data keeps flowing. It changes the model by replacing it with a
new component because changing the settings of a component in a running
child recreates it and stops its output
([Change a component's configuration](#change-a-components-configuration)).

Read the definition and each step in
[the process test](../../../components/instance-host/tests/processes.rs).
The lesson uses this fixture rather than Stockroom because isolation needs a
host program that launches and supervises child processes, which
`drasi-instance-host` is and Stockroom's single-process lessons are not; the
fixture's counter, arithmetic and capture plugins also let the test check
every value that crosses the boundary.

**Summary.** A host loads only libraries it trusts, verified independently of
their path; the Host SDK checks each library's metadata and ABI version and
keeps every component's contract across the library boundary. Normal DrasiLib
instances and bridges keep contracts across a process boundary, and a child
instance gives a separate failure boundary, not a sandbox. Neither packaging
nor isolation creates stronger delivery guarantees on its own. The final
application must still identify who owns every unfinished action.

## Part V - Extend drasi-lib with plugins

Every plugin Stockroom has used so far was written by someone else. In this part
Stockroom writes its own: a source that reads a warehouse's stock file, a
reaction that sends reorders to a supplier, a continuous model that ranks them,
a bootstrap provider that serves the stock file's current products, a service
that reports on the reorders, a secret store that holds the database password,
an identity provider that supplies credentials, and a state store that keeps
component state. All but the state store live in the starter's
[src/extensions](stockroom/src/extensions/mod.rs) module, built with the plugin
SDK alone, and Stockroom loads them through the Host SDK exactly as it loads the
PostgreSQL and HTTP plugins of Chapter 9. The state store, like every state
store, is linked into the host ([ledger.rs](stockroom/src/ledger.rs)). Each
chapter ends with the standard that a production plugin of its type meets, and
the last chapter tests, packages, signs and publishes a plugin.

### 20. Write a source plugin

At the end of this chapter Stockroom's own source, `stockroom.source/warehouse-feed`,
replaces the database of Chapter 9: it polls `inventory.json` and publishes
each product that changed. You will know the parts every plugin has (a factory,
a configuration schema, a declaration, a lifecycle) and what a source adds.

#### Run the warehouse feed

[feed.yaml](stockroom/feed.yaml) is Chapter 9's definition with Stockroom's
feed in place of the PostgreSQL source and its snapshot provider:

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

A **plugin** is a library of factories built with the plugin SDK; each factory
implements one kind and builds its components. The **host** is the application
that loads the library through the Host SDK and runs its components in a graph.
**The Host**, with a capital H, is the Host SDK code in that application: it
loads plugins, binds their services and drives their components.
Use these libraries for distinct purposes:

| Library | Responsibility |
|---|---|
| `drasi-lib` | Own the in-process graph, resources, and runtime lifecycle |
| `drasi-contracts` | Share envelope, schema, codec, and service messages |
| `drasi-core-types` | Share graph and result values without the evaluator |
| `drasi-plugin-sdk` | Implement components and their factories, and export them |
| `drasi-host-sdk` | Verify and load plugin libraries, and connect their operations to graph-owned interfaces |

Of the Drasi crates, a plugin depends on `drasi-plugin-sdk` only: it takes
the contracts and core types through `drasi_plugin_sdk::contracts` and
`drasi_plugin_sdk::types`, never from `drasi-lib`. It also uses ordinary
crates such as async-trait, anyhow, serde and tokio. The rule holds in every
dependency section of a plugin crate, its development dependencies and
optional features included: `drasi-lib` and `drasi-host-sdk` belong to hosts.
A plugin's own tests use the SDK's conformance kit (Chapter 20); a test that
runs its components in a DrasiLib graph belongs to a host, as drasi-core's
are in the Host SDK's test suites, and code that a plugin's users host beside
DrasiLib goes in a crate of its own. In drasi-core,
`make check-plugin-dependencies` refuses a plugin crate that declares
either. The host's graph schedules all of its processing: it
calls each component's operations, and a plugin runs no processing loop of its
own. The SDK runs the plugin's I/O (sockets, timers, `tokio::spawn`) on the
plugin's own I/O runtime, so a plugin starts no runtime either; the
[plugin interface reference](../../../docs/reference/plugin-interface.md#loading)
gives the settings that size it. Each component implements `PluginComponent`
and the trait for its role:

| Role | Trait | Required processing methods |
|---|---|---|
| Source | `PluginSource` | `next`, which returns `None` only when the source is exhausted |
| Continuous model | `PluginContinuousModel` | `transform`, from one input envelope to zero or more output envelopes |
| Reaction | `PluginReaction` | `completion`, which returns `Handled` or `Accepted` ([Chapter 4](#4-maintain-an-application-view)), and `handle` |
| Service | `PluginService` | `run` |

A reaction whose deliveries the Host tracks implements `DeliveryHandler` in
place of `PluginReaction` (a `PluginComponent` that does is a
`PluginDeliveryReaction`), or `PluginTransactionalDeliveryReaction` to complete
each operation in the host's transaction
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
| Hooks return `anyhow::Result<()>` | Hooks return `LifecycleResult`. Classify a failure with `LifecycleError::retryable`, `terminal`, `unsupported` or `cancelled`, or with `LifecycleError::new` and any `FailureKind`. The SDK classifies any other error inside the plugin with `drasi_contracts::failure_kind`, and a hook's error it cannot classify is `permanent`. Some errors are classified differently from the same error in an in-process hook ([failure kinds](../../../docs/reference/errors.md#failure-kinds)), so classify a failure yourself when you know what a retry can do |
| `start(&StartContext)` | `start(&mut StartContext)`. The context carries activation credentials when the factory declares them, `activation_scope()` creates an owner for the activation's workers, and `output_sequence_floors()` and `output_incarnation()` say where each output's numbering continues |
| A reaction's `handle` fails the reaction with a `LifecycleError` that is not retried | A plugin reaction's error is retried unless it carries a `DeliveryFailure` class; to stop at an input, return `DeliveryFailure::permanent` under the `stall` policy ([Handle each change and classify its failures](#handle-each-change-and-classify-its-failures)) |
| `worker_failures` fails the component promptly when a worker returns an error | A worker spawned through `ActivationScope` fails the activation when it returns an error. The owned-worker helpers report panics only, so a worker they own surfaces its error once, from the next processing call, for example when `next` finds the worker's channel closed. Neither is reported again from `stop` ([Keep background work owned](#keep-background-work-owned)) |
| `stop` gets `StopMode::Abort` only for a quarantined object | The Host also stops a plugin with `StopMode::Abort` after a failed start, when the plugin has a bootstrap input or committed input progress, to clean up what the start owned |
| `passive_component_lifecycle!()`, whose hooks all succeed | `passive_lifecycle!()`, whose hooks all succeed |
| Deleting the component reaches `dispose` as `StateIntent::Erase`; a component that owns nothing completes it as a no-op | The Host requests `StateIntent::Erase` on every deletion and erases what it keeps for the component; `Capabilities::erases_owned_state` declares that the plugin also owns external state it erases |
| `configuration()` can report that the configuration is unavailable | `configuration()` is required; the Host validates its result against the factory's schema |
| `claims()` and `description()` declare the component's guarantees, and a factory's `declare` must declare the same | The factory's `declare` declares them; the Host adds what it owns ([Implement the factory](#implement-the-factory)) and uses the result as the component's claims and description |
| `ComponentManagement` with `assess` and `apply` | `PluginManagement`, returned from `PluginComponent::management()` and declared with `Capabilities::management` and the supported `Capabilities::update_modes` ([Take a change while the component runs](#take-a-change-while-the-component-runs)) |
| Factory `declare` returns the `Fingerprints` updates are planned from | `declare` may return fingerprints; without them the SDK computes them from the schema's `Field::change` marks. `PluginManagement::assess` may lower the boundary within the class |

#### Implement the factory

A factory implements the SDK's `Factory` trait. Its methods perform no
I/O, start no work and read no mutable external state; `create` only builds the
object:

| Method | Required | Returns |
|---|---|---|
| `metadata()` | Yes | `FactoryMetadata`: implementation name and version, role, configuration version and schema, ports and their schemas, a reaction's completion, `Capabilities`, the kind's capability lists and its fingerprint version |
| `configuration()` | Yes | The configuration `Schema`: every field with its type, description, default and allowed values |
| `declare(&DeclareRequest)` | Yes | The instance's `InstanceDeclaration` for one configuration and the claims of its bound resources |
| `create(&CreateRequest, ControlSender, ServiceBindings)` | Yes | The inactive component, as a `CreatedComponent`. When an approved update rebuilds a component, the request's `update_directive` carries the plan's data policy; a component that keeps no state can ignore it, and one that keeps state must carry it out or refuse |
| `activation_credentials()` | When the factory declares activation credentials | The endpoint the Host acquires credentials for |
| `bootstrap_coordination()` | When the factory declares bootstrap coordination | The coordinator that opens the source's paired bootstrap providers |
| `owned_state_inventory()` | When the factory declares `Capabilities::owned_state_inventory` | The inventory that lists and erases the external state of removed components, for orphan pruning ([Implement the lifecycle and erasure](#implement-the-lifecycle-and-erasure)) |

`declare` returns the instance's **declaration**: the capabilities it provides
and requires at its sites, including what it requires of its bound resources,
and its relational facts
([Declare what a component guarantees](#declare-what-a-component-guarantees)).
It must be pure: no construction, resources or I/O. Every claim must lie within
the lists `FactoryMetadata::with_kind_capabilities` publishes for the kind; the
SDK checks the lists when the library loads and each declaration when it is
made. Unless `declare` returns fingerprints of its own, the SDK computes them
from the schema's `Field::change` marks. The Host checks the answer and adds
the claims of what it owns: the bootstrap ports it adds, and the storage it
needs for each host service you declare
([Declare host services](#declare-host-services)). A plugin never declares
those itself, and the Host never interprets the plugin's configuration. `FactoryMetadata`'s fingerprint version says what the
fingerprints mean: raise it when that changes, and every instance's state
changes with it. `DeclareRequest` has
helpers for common cases, such as `volatile_continuous_model()`,
`unkeyed_reaction(policy)` and `delivery_reaction(guarantee, policy)`, and
`wire::kind_lists` has the matching lists.

Describe the configuration once. A `config::Schema`, built from
`config::Field`s, supplies both `configuration()` and the schema that
`FactoryMetadata` publishes. Reuse the typed
configuration's default functions and limit constants instead of repeating
them. Plugins share one convention:

- Keys are lowerCamelCase at every level, and every configuration type rejects
  unknown fields. The SDK refuses a schema key in another case when the plugin
  is defined.
- Each published default equals the parser's default.
- Mark each secret field with `Field::secret()`, at whatever depth it sits:
  DrasiLib resolves references anywhere in a configuration, and a secret field
  accepts only a secret reference. Mark the secret field itself, never a whole
  nested object. Descriptions and defaults never contain a secret value.
- A reaction publishes its permanent-failure policy with
  `Field::on_permanent_failure()`
  ([Handle delivery failures](#handle-delivery-failures)).

The schema checks field types and published limits. `declare` applies the
rules it cannot express, such as one setting bounding another or a rule about
the bound resources, with the same parsing `create` runs, so a bad value is
refused before anything is stored or built. Each component returns
the configuration it runs with from `PluginComponent::configuration()`. The Host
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
        .default_description("every warehouse"),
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
  fingerprints from these marks. A running application that changes a state
  setting rebuilds the feed with its state reset
  ([Change a component's configuration](#change-a-components-configuration)),
  and because Stockroom gives components predictable IDs, a new run with a
  changed state setting gives the feed a new ID.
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
that names the setting and gives the feed's message:

```text
Stockroom: invalid graph definition: sources.inventory.config.warehouse: warehouse must not be empty; leave it out for every warehouse [R7]
```

`[R7]` marks a refusal by the plugin's own rules, the ones its `declare`
applies. Remove the line afterwards, or set it to `west`.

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

    /// The feed's data schema; reading it does no I/O and never waits for
    /// `next`.
    fn source_schema_reader(&self) -> Option<Arc<dyn SourceSchemaReader>> {
        Some(Arc::new(ProductSchema))
    }
}
```

`read_changes` reads the file and compares it with the products the feed last
published: a new SKU becomes an `Insert`, a changed one a `Replace`, and a
missing one a `Delete`. The file holds each product's full row, so a changed
product replaces the old image, as in
[Chapter 2](#distinguish-inserts-patches-and-deletions). Each element's
reference is the feed's component ID and the SKU. Stockroom turns on
predictable component IDs
([Let the library assign component identities](#let-the-library-assign-component-identities)),
so the same name, kind and state settings give the feed the same ID in every
run, and the same product the same identity. Renaming the feed, or changing
its `path` or `warehouse`, gives it a new ID unless its entry names its `id`.
Each change's effective time is the
Unix epoch milliseconds of the read that found it, as for the file source in
[Chapter 2](#supply-meaningful-time). A feed that starts again therefore
publishes changes newer than any a persistent query has saved, and the query
applies them. A file that cannot be read or parsed publishes nothing and
leaves the feed's products as they were. `GraphChangeCodec::encode_changes` encodes the batch with the feed's
stream and a sequence number that grows by one with each envelope; the graph
adds the output's incarnation, so a feed that starts again in a new process
numbers above everything it sent before. Inside a running host, an update can
build the feed again (Chapter 18). The graph keeps each output port's last
sequence across that rebuild and refuses an output at or below it (`output
sequence must strictly increase`), so the feed's `start` raises its counter
to the **sequence floor** that `StartContext::output_sequence_floors()`
reports for its `out` port, and the rebuilt feed continues the numbering.

The graph drops a pending `next` when it pauses or stops the source, so make
`next` cancellation-safe: keep any change you have taken until you return it.
The feed updates its products only after its last `.await`.

**Try it.** While the lesson runs, save `inventory.json` with a syntax error,
for example by deleting its last `]`. The receiver prints nothing. Restore the
file with quantity 3 and save again: the receiver prints the `ADD`.

#### Publish the feed's data schema

A source can also describe the data it publishes, so that a program or a tool
can see the graph's shape without reading the source's configuration. The
feed's last method above, `PluginSource::source_schema_reader`, returns a
`SourceSchemaReader`. The Host reads the schema independently of `next`, so
`source_schema_reader` must do no I/O and must not wait for `next`, and
`describe_schema` must finish in bounded time. The SDK serves the reads only
while the source is running:

<!-- excerpt: stockroom/src/extensions/feed.rs#feed-schema -->
```rust
/// The feed's data schema: the `Product` nodes it publishes, with a property
/// for each field of a product in the stock file.
struct ProductSchema;

#[async_trait]
impl SourceSchemaReader for ProductSchema {
    async fn describe_schema(&self) -> anyhow::Result<Option<SourceSchema>> {
        let property = |name: &str, data_type, description: &str| PropertySchema {
            name: name.into(),
            data_type: Some(data_type),
            description: Some(description.into()),
        };
        Ok(Some(SourceSchema {
            nodes: vec![NodeSchema {
                label: "Product".into(),
                properties: vec![
                    property("sku", PropertyType::String, "The stock-keeping unit."),
                    property("quantity", PropertyType::Integer, "Units on hand."),
                    property("minimum", PropertyType::Integer, "Units to keep on hand."),
                    property(
                        "warehouse",
                        PropertyType::String,
                        "The warehouse that holds it.",
                    ),
                ],
            }],
            relations: Vec::new(),
        }))
    }
}
```

`describe_schema` returns a `SourceSchema`: the node labels the source
produces, here `Product`, and its relation labels, each with the properties
it knows, their types and descriptions. It returns `None` when the source has
no schema to give, and an error when a read fails. A database source reads the
tables it captures; the feed's products always have the stock file's four
fields. With the feed running, `DrasiLib::get_source_schema_by_name` returns
this schema for `inventory`, and `graph_schema` lists `Product` with the feed
among its sources and `low-stock` among the queries that read it; a source
without a reader is listed in its `sources_without_schema`
([Chapter 8](#expose-metadata-without-exposing-secrets) reads them). The
`the_feed_publishes_its_data_schema` test checks both.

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

    async fn start(&mut self, context: &mut StartContext) -> LifecycleResult {
        // A Start cancelled before it runs starts nothing.
        if context.cancellation().is_cancelled() {
            return Err(LifecycleError::cancelled());
        }
        // A second start while running is a host error, not a no-op.
        if self.running {
            return Err(anyhow::anyhow!("the warehouse feed is already running").into());
        }
        // A feed built again in a running host continues the numbering its
        // output carried: the graph refuses an output at or below the floor.
        if let Some(floor) = context.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
        }
        self.running = true;
        Ok(())
    }

    // The Host pulls `next`; the feed runs no work of its own to pause.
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

`start` first refuses a Start cancelled before it runs, with
`LifecycleError::cancelled()`, and a second Start while the feed runs, as the
[source standard](../../../components/sources/STANDARD.md#hook-by-hook)
requires of every source. `passive_lifecycle!` implements the named hooks as
immediate successes. The graph pulls the feed's output, so a paused feed is
not asked for more and `pause` and `resume` have nothing to do; a source with
its own workers gates them instead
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

An erasing `dispose` runs only when a component is deleted or reset. State a
component keeps outside the graph can still be left behind: a process can stop
before the erasure finishes, and a predictable ID changes with the settings
the component's state depends on. A kind whose components key such state by
their component ID lets DrasiLib's orphan pruning
([Prune data no component owns](#prune-data-no-component-owns)) remove it. Its
factory declares `Capabilities::owned_state_inventory`, which requires
`erases_owned_state`, and returns an `OwnedStateInventory` from
`Factory::owned_state_inventory`. Here a kind's components each keep a spool
file named by their ID:

<!-- illustration: external-state-inventory -->
```rust
use drasi_plugin_sdk::contracts::{OwnedStateEntry, OwnedStateQuery};
use drasi_plugin_sdk::{wire::CreateRequest, OwnedStateInventory};

/// The spool files of a kind's components: one per component ID, in the
/// directory their `spool` setting names.
struct SpoolFiles;

fn spool(component: &CreateRequest) -> anyhow::Result<std::path::PathBuf> {
    let directory = component.configuration["spool"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("spool is required"))?;
    Ok(directory.into())
}

#[async_trait::async_trait]
impl OwnedStateInventory for SpoolFiles {
    /// The files of removed components that `component`'s settings reach.
    async fn list(
        &self,
        component: &CreateRequest,
        query: &OwnedStateQuery,
    ) -> anyhow::Result<Vec<OwnedStateEntry>> {
        let mut orphans = Vec::new();
        for owner in &query.candidates {
            let file = spool(component)?.join(owner.to_string());
            if tokio::fs::try_exists(&file).await? {
                let key = file.display().to_string();
                orphans.push(OwnedStateEntry::owned(key, owner.clone()));
            }
        }
        Ok(orphans)
    }

    /// Removes one file as the erasing `dispose` does: a file already gone
    /// is erased.
    async fn erase(
        &self,
        _component: &CreateRequest,
        entry: &OwnedStateEntry,
    ) -> anyhow::Result<()> {
        match tokio::fs::remove_file(&entry.key).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}
```

DrasiLib calls both with the request of a live component of the kind, because
only its settings reach the external system, and asks each kind about its own
removed components, `query.candidates`: list their state. A kind that can tell
its own graph's state from another graph's may also list state that no
component in `query.live`, every component configured now, owns. Never list a
live component's state. When no live component of a kind remains, its orphans are
reported as unreachable rather than erased. The PostgreSQL source drops the
replication slots of removed sources this way.

#### Take a change while the component runs

The feed's `pollIntervalMs` is marked `runtime`, so a new interval builds the
feed again. A component that can take a change while it runs applies it
itself, at a boundary the graph establishes: a completed pause (`InPlace`) or a
stop (`Restart`). Three things go together:

- the setting's change mark allows the boundary: a `live` setting can be taken
  in place, a `runtime` one at a stop at most, and a state setting always
  builds the component again;
- the factory declares `Capabilities::management` and lists the boundaries in
  `Capabilities::update_modes`;
- the component returns its `PluginManagement` from
  `PluginComponent::management()`.

`PluginManagement::assess` answers whether, and at which boundary, the running
object can take a proposed configuration; `apply` makes the change. The SDK's
`update_planning::BoundaryPlanner` records the boundary each changed setting
needs and returns the strongest. For a polling source whose `pollIntervalMs` is
marked `live`:

<!-- illustration: live-management -->
```rust
use drasi_plugin_sdk::lifecycle::{ApplyContext, ApplyError, Assessment, UpdateBoundary};
use drasi_plugin_sdk::update_planning::{self, BoundaryPlanner};
use drasi_plugin_sdk::wire::{ApplyUpdateRequest, UpdateRequest};
use drasi_plugin_sdk::PluginManagement;

/// The settings of a polling source.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Polling {
    path: String,
    poll_interval_ms: u64,
}

fn polling(configuration: &serde_json::Value) -> anyhow::Result<Polling> {
    Ok(serde_json::from_value(configuration.clone())?)
}

/// A new interval is taken at a pause; a new file needs a new object.
fn plan(current: &Polling, proposed: &Polling) -> Assessment {
    let mut planner = BoundaryPlanner::default();
    planner.field("path", current.path != proposed.path, UpdateBoundary::Replace);
    planner.field(
        "pollIntervalMs",
        current.poll_interval_ms != proposed.poll_interval_ms,
        UpdateBoundary::Pause,
    );
    planner.assessment()
}

/// What the running source can change: its interval, and the configuration
/// it reports.
struct LivePolling {
    interval_ms: u64,
    configuration: serde_json::Value,
}

#[async_trait::async_trait]
impl PluginManagement for LivePolling {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        let (current, proposed) = update_planning::configurations(request, polling)?;
        Ok(plan(&current, &proposed))
    }

    async fn apply(
        &mut self,
        context: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> std::result::Result<(), ApplyError> {
        update_planning::ensure_plan_boundary(&update.plan, context.boundary())?;
        let unchanged = update.request.current.configuration == self.configuration;
        update_planning::confirm_update(update, "source", unchanged, || {
            self.assess(&update.request).map_err(ApplyError::Failed)
        })?;
        let proposed = polling(&update.request.proposed.configuration)?;
        self.interval_ms = proposed.poll_interval_ms;
        self.configuration = update.request.proposed.configuration.clone();
        Ok(())
    }
}
```

`update_planning::configurations` parses both sides after checking that the
request updates the same component. `apply` first refuses a plan its boundary
cannot carry (`ensure_plan_boundary`). `confirm_update` then refuses the change
if the object's configuration has changed since it was assessed, and asks
`assess` again, because the answer must still be the accepted plan. On success
the object reports the new configuration from `configuration()`. `Refused` and
`Failed` leave the object unchanged; `Damaged` retires it.

The component exposes its management from `PluginComponent::management`. A
component that implements `PluginManagement` itself, as the counter source
does, returns `Some(self)` from
`fn management(&mut self) -> Option<&mut dyn PluginManagement>`, and its
processing reads the interval from the field `apply` sets. Its factory
declares `Capabilities { management: true, update_modes:
vec![ComponentUpdateMode::InPlace], .. }`; the SDK refuses a component whose
management doesn't match that declaration. The counter takes only an
`intervalMs` change, and only inside a completed pause or while it is stopped:
`update_planning::instance_boundary` refuses an in-place `apply` to a counter
that is running and not paused, and `assess` answers every other change as
unsupported, so the graph plans it from the change marks, as it does for a
component without management. A counter built again starts its values and
element IDs again, and continues the `out` numbering above the sequence floor,
as the feed does. The warehouse feed takes no change while it runs: its
`pollIntervalMs` is a runtime setting, so a new interval builds the feed
again.

Management is one of the capabilities a component serves through a
**capability handler**, a typed object returned by an accessor whose default
is `None`. The others are its
input bindings, a source's re-read check, a continuous model's bootstrap
input, durable output, continuations and wakeups, and a reaction's batches and
snapshot readers. A handler is present exactly when the factory declares its
capability, and the SDK checks this when it constructs the component: a
handler without its declaration, or a declaration without its handler, is
refused (`management capability mismatch`, `wakeup handler does not match its
declared capability`).

This is the plugin side of the `ComponentManagement` of
[Change a component's configuration](#change-a-components-configuration). The
in-process `assess` takes the current and proposed specifications and returns
`None` when it has no opinion, and its `apply` receives a
`ComponentUpdateContext`; the plugin's `assess` receives the `UpdateRequest`,
both creation requests, and always answers. On both sides the answer may only
lower the boundary within the class the fingerprints give, and a change the
object cannot take builds it again.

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
        Arc::new(ReorderSummaryServiceFactory),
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
The plugin ID names the package. A package named `drasi-<role>-<name>` may
publish kinds of that role only (Chapter 25); Stockroom's plugin publishes
several roles, so its ID, `stockroom-plugins`, names no role. Each factory's
implementation name is its kind, such as `WAREHOUSE_FEED`,
`stockroom.source/warehouse-feed`, and the role in the kind must match the
metadata constructor (`FactoryMetadata::source` for `.source/`); the SDK
refuses a mismatch when the plugin is defined.
The bootstrap provider, the service, the secret store and the identity provider
are the subjects of Chapters 23 and 24, and the tracked notifier, built with the
`persistence` feature, of an Alternative in Chapter 21. Stockroom registers the
plugin beside the integrations of Chapter 9:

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

#### Generate settings structs for the plugin's kinds

A program can add a component with the builder's `with_source`,
`with_continuous_model` or `with_reaction` instead of writing it in a definition
([Register the plugins the definition names](#register-the-plugins-the-definition-names)).
`Entry::kind` accepts any settings and leaves them to be checked when DrasiLib
builds. A plugin can give programs a struct for each of its source, continuous
model and reaction kinds instead, generated from the configuration schema it
already publishes, so that the compiler checks the setting names and types.
Nothing is written by hand beyond the module: declare `pub mod settings;`
with an empty `settings.rs`, and one test keeps it current. Stockroom's
[settings.rs](stockroom/src/extensions/settings.rs) holds a struct for every
kind its plugin has, those of Chapters 21 and 22 included; this chapter uses
the feed's `WarehouseFeedSource`:

<!-- excerpt: stockroom/src/connect.rs#settings-check -->
```rust
#[test]
fn the_settings_structs_are_current() -> anyhow::Result<()> {
    drasi_plugin_sdk::settings::check(
        &crate::extensions::plugin()?,
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/extensions/settings.rs"),
    )
}
```

`drasi_plugin_sdk::settings::check` leaves a current file alone. When a schema
has changed, it rewrites the file, formatted as `cargo fmt` formats it, and
fails once, so that you see the change and commit it. Stockroom runs the test
with the `persistence` feature, with which its plugin registers every kind, and
[plugin/src/lib.rs](stockroom/plugin/src/lib.rs) exports the module beside the
plugin's definition.

Each struct is named after its kind's name and role:
`stockroom.source/warehouse-feed` is `WarehouseFeedSource`,
`stockroom.reaction/reorder-notifier` is `ReorderNotifierReaction`, and a
continuous model's struct starts with `Continuous`, as
`ContinuousReorderPriority` does. It has a public field for each setting an
author writes, so `WarehouseFeedSource` has `path`, `poll_interval_ms` and
`warehouse` but nothing for the derived `stream`:

- A setting with a default starts at it, and a field left at its default is
  not written to the entry, so the plugin's own default applies.
- A setting without a default, such as `warehouse`, is an `Option`.
- A setting with allowed values is an enum, such as
  `ReorderNotifierReactionOnPermanentFailure`; an object with declared members
  is a struct, and a list or map a `Vec` or `BTreeMap`.
- A struct with required settings has `new`, which takes them; one without
  implements `Default`.

A struct converts into the `Entry` the builder takes, with its kind and the
kind's version, so with several versions of a kind registered each struct
selects its own. A test writes `notify.yaml`'s graph with them:

<!-- excerpt: stockroom/src/connect.rs#settings-builder -->
```rust
let core = builder(stockroom_plugin(None)?)?
    .with_source("inventory", WarehouseFeedSource::new(stock_file))
    .with_continuous_model(
        "low-stock",
        drasi_lib::Entry::kind("drasi.continuous-model/query")
            .input("inventory")
            .setting("query", LOW_STOCK),
    )
    .with_reaction(
        "supplier",
        ReorderNotifierReaction::new(order_file).input("low-stock"),
    )
    .build()
    .await?;
```

`builder` is the builder of Chapter 9 without a definition. A reaction's or
continuous model's struct has `input`, which returns its entry with that input.
The query plugin publishes a struct of the same kind,
`drasi_continuous_model_query::settings::ContinuousQuery`; here the query is
written with `Entry::kind`, as any kind can be. `entry()` returns a struct's
entry for what it has no field for: a reference such as `${param:port}` in a
setting that is not text, the component's state store, or whether it starts.

#### Declare host services

A component never takes ownership of the graph's storage or progress;
it receives capabilities from the Host instead. Its factory declares the
**host services** its components are constructed with once, in
`Capabilities::services` (a `HostServices` value). In a graph, the Host binds
the declared services from the component's resource dependencies and passes
them together to `create` in `ServiceBindings`:

| `HostServices` field | Role | The component receives | Binding |
|---|---|---|---|
| `source_progress` | Source | `HostSourceProgress`, a read-only view of the source's port view: the oldest position its running subscribers saved, and its reserved change numbers. The optional binding names the `StateStore` resource that keeps it | Optional |
| `source_admission` | Source with one output | `HostAdmission`, which admits input into the host's QoS channel | Optional |
| `output_snapshot_reads` | Reaction or continuous model | `HostOutputSnapshots`, committed snapshots of allow-listed outputs | Optional |
| `delivery_reaction` | `Handled` reaction without snapshot inputs | Delivery one operation at a time through the Host; for an exactly-once input its `DeliveryRunner` records each completed operation ([Track deliveries with the Host's delivery runner](#track-deliveries-with-the-hosts-delivery-runner)) | Required |
| `reaction_batching` | Reaction | Batches of inputs that the Host collects, through the `PluginReactionBatching` handler that `PluginReaction::batching` returns | — |
| `component_state` | Source or reaction | `ComponentStateService` in `ServiceBindings::state`: durable component-scoped key/value state, kept in the store bound to the component's `state` slot, or with its admission journal | Optional |
| `bootstrap_coordination` | Source that also declares `source_progress` | A coordinator for its paired bootstrap providers, from `Factory::bootstrap_coordination`; it can't be combined with `component_state`, and the coordinator builds the source with the other bound services | — |
| `activation_credentials` | Any | Credentials from an identity resource on each start and on an erasing dispose ([Supply credentials to a component](#supply-credentials-to-a-component)) | Optional |
| `credentials` | Any | `CredentialService`, which requests credentials from an identity resource with a bounded context during an activation | Optional |

A continuous model that uses the host's indexed processing declares
`Capabilities::indexed_processing` and always receives
`ServiceBindings::processing`. The SDK refuses a binding that the factory does
not declare and a construction that lacks a required one.

For each service it serves, the Host also claims the storage it needs on the
component's behalf: `indexedState` of the `processing` slot, and
`keyValueState`, a state store's keyed-value service (Chapter 24), of the
`state`, `source_progress`, `input_progress` and `delivery` slots, with
`persistence` of a delivery reaction's `delivery` slot. Two services have real
plugins to read: the HTTP source admits pushed input through
`source_admission`, and the SQLite source resumes from its port view through
`source_progress`; the
[plugin SDK guide](../../../components/plugin-sdk/README.md) covers both.

Each fact has one owner, so the SDK refuses a definition whose services name
two owners of the same fact, such as admission together with a progress
service, or bootstrap coordination together with component state. A
declared service never widens what the component
guarantees:

- A source with a bound admission channel publishes only through it; the Host
  does not call `next`.
- A bound `source_progress` service does not by itself mean that the source
  retains its input for replay. A source declares its retention separately.
- A transaction participant has no commit operation, workers or external
  effects.
- A delivery reaction's local completion record cannot make a remote effect atomic.

#### Let a returning subscriber re-read the source's history

A source that keeps its own history can let a returning subscriber catch up by
reading that history again. It declares `rereads` in its description
(`ComponentDescription::with_rereads`): when the graph moves the source's port
view back to a returning subscriber's saved position, the source reads its live
stream again from there. The source learns of a re-read from its port view: it
declares `source_progress`, reads the view through `HostSourceProgress`, and
when the view's `reread_generation` increases, reads its live stream again
from the view's checkpoints. Before the graph does, it asks the source whether the
position is still in its history. A factory that declares
`Capabilities::reread_check` returns that check, a `SourceRereadCheck`, from
`PluginSource::reread_check`. A `false` answer fails only that subscriber's
catch-up, with `CatchUpFailure::PositionUnavailable`, and the subscriber then
resets or fails as its recovery policy says. Stockroom's SQLite source of Part
III, `drasi.source/sqlite-replay-transactions`, declares both and answers from
its journal. For a source that stamps each change with its offset in an
append-only log:

<!-- illustration: reread-check -->
```rust
use drasi_plugin_sdk::contracts::SourceCatchUp;
use drasi_plugin_sdk::SourceRereadCheck;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

/// The oldest offset the source's log still holds, which its worker raises
/// as it trims the log.
struct RetainedLog {
    oldest: Arc<AtomicU64>,
}

#[async_trait::async_trait]
impl SourceRereadCheck for RetainedLog {
    /// A position is the offset of the change, as eight big-endian bytes. The
    /// changes after it can be read again while the log holds the next offset.
    async fn can_reread(&self, after: &SourceCatchUp) -> anyhow::Result<bool> {
        let Some(position) = &after.position else {
            return Ok(false);
        };
        let offset = u64::from_be_bytes(<[u8; 8]>::try_from(&position[..])?);
        Ok(self.oldest.load(Ordering::Acquire) <= offset.saturating_add(1))
    }
}
```

The Host calls the check while the source starts or runs, independently of
`next` and of the lifecycle hooks, so it must not wait on the source's
processing; while the source is still starting, it answers from what the
source has stored.

A source that declares `source_progress` has a port view, so the graph must be
able to catch up each persistent subscriber that returns behind it. It accepts
such a subscriber's data edge only when the source declares `rereads`, or
offers catch-up through a paired provider
([Catch up a returning subscriber](#catch-up-a-returning-subscriber)). A
source with a port view that declares neither refuses every persistent
subscriber with `CatchUpUnavailable` when the edge binds. The warehouse feed
declares no `source_progress`, so it has no port view, and its persistent
subscribers are accepted.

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
worker and await a join. A plugin component's hooks run in its **telemetry
scope**, which attributes every log record and span made there to the
component ([Set up logging](#set-up-logging)), and
`spawn_owned_component_worker` keeps the task in that scope;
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

A source reports a worker's failure once, when it happens, and never again
from Stop. Register each long-lived worker in `start`, with
`own_component_worker` in a slot the component reaches through `&mut self`,
or with `spawn_component_worker` when the source keeps the handle in its own
activation state; both report a panic as soon as it happens. Then:

- **Pause.** Keep one `PauseControl`
  (`drasi_plugin_sdk::contracts::runtime::pause`) for the source, and give
  each worker that reads, admits or emits on its own a `PauseGate` from its
  `gate()`. The worker calls `wait_running().await` wherever it holds no open
  unit of work; the call returns `false` once the control closes, and the
  worker then exits. Around a long wait, such as an accept, a read or a
  sleep, the worker uses `pause_requested()` in a `select!`, so that it
  returns to its boundary when a pause is requested. The `pause` hook returns
  `self.pause.pause(ctx.deadline(), ctx.cancellation()).await`, which
  completes once every gate has acknowledged; if the deadline passes (a
  retryable error) or the Host cancels it, the request is withdrawn and the
  workers keep running. The `resume` hook calls `self.pause.resume()`. A
  request handler that admits work without being a worker watches
  `requests()` and refuses new work while a pause is requested.
- **Stop.** Signal the workers, for example with a `workers::StopSignal`
  that `start` arms and `stop` sends the stop mode, then join each one with
  `join_owned_worker` (it aborts at the timeout), `join_owned_worker_gracefully`
  (it never aborts, for a worker that must drain) or `cancel_owned_worker`
  (for `StopMode::Abort`). A worker that ended with an error has already
  reported it, through `next` or status, and the SDK has already reported a
  panic, so log either at debug level and succeed. A worker still running at
  the deadline makes `stop` return a retryable error; its slot keeps the
  handle, and a later stop finishes the join.

A component can instead own one activation's workers with the plugin SDK's
`ActivationScope` (in `drasi_plugin_sdk::lifecycle`), which follows the same
rules: create it in `start` with `context.activation_scope()`, spawn each
worker through its `spawn` method with a gate from `gate()`, and return
`scope.pause(context).await`, `scope.resume()` and
`scope.stop(context).await` from the matching hooks. `spawn` keeps the
component's telemetry scope, and reports a panic, or an error a worker
returns before Stop begins, when it happens, as a retryable failure of the
activation. `stop` then logs it at debug level and succeeds; it fails only
for an error a worker returns while stopping, or for a worker still running
at the deadline, which it keeps for a later stop
([source standard](../../../components/sources/STANDARD.md#workers-pausing-and-reconnecting)).
Keep the scope until `stop` succeeds, because dropping it aborts any worker it
still owns. The profiler reaction uses one.

A component that owns no instance or activation work implements
every hook with `passive_lifecycle!()` inside its `#[async_trait]` impl. Its
`pause` succeeds immediately, so such a component runs no workers that could
produce output while paused.

Pausing or stopping a service can drop its `run` future. Pause any
independently owned workers in `pause` and resume them in `resume`. A listener
cannot treat a dropped `run` future as proof that its connections stopped; it
returns `unsupported` from `pause` if it cannot hold them.

#### Report readiness through control messages

Some work is not ready when `start` returns: a listener still binding, a
connection still opening. A component that knows when it is ready reports it
through **control messages**, low-volume notifications between connected
components. Every `create` receives a `ControlSender`; the Host binds it only
for a factory that declares `Capabilities::control`, and such a `create`
returns the handler of the messages the component receives in
`CreatedComponent::control_handler`. With `Capabilities::readiness` as well,
the graph keeps the component starting after `start` returns until it sends
`Ready`: `ControlSender::ready()` reports it to the component's producers, and
`not_ready()` withdraws it while, for example, a connection is down. A task
that follows a connection worker's state, and a handler that keeps which peers
are ready:

<!-- illustration: control-readiness -->
```rust
use drasi_plugin_sdk::contracts::ComponentId;
use drasi_plugin_sdk::{ControlMessage, ControlNotification, ControlSender, PluginControlHandler};
use std::{collections::BTreeSet, sync::Mutex};

/// Reports the component ready while its connection is open; ends when the
/// connection worker drops its sender.
async fn report_readiness(
    control: ControlSender,
    mut connected: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    loop {
        if *connected.borrow_and_update() {
            control.ready()?;
        } else {
            control.not_ready()?;
        }
        if connected.changed().await.is_err() {
            return Ok(());
        }
    }
}

/// The peers that last reported themselves ready.
#[derive(Default)]
struct ReadyPeers(Mutex<BTreeSet<ComponentId>>);

#[async_trait::async_trait]
impl PluginControlHandler for ReadyPeers {
    async fn on_message(
        &self,
        message: ControlMessage,
        _control: ControlSender,
    ) -> anyhow::Result<()> {
        let mut ready = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("the peer set is poisoned"))?;
        match message.notification {
            ControlNotification::Ready => {
                ready.insert(message.from);
            }
            ControlNotification::NotReady => {
                ready.remove(&message.from);
            }
            _ => {}
        }
        Ok(())
    }
}
```

`PluginControlHandler::on_message` receives what the component's neighbors
send it, independently of its data operations: `Ready`, `NotReady`,
`Available`, `Unavailable` or a plugin-defined `Custom` notification. A
handler bounds its work and returns; success acknowledges nothing. Control
messages are not data: `ControlSender::send` never waits, and fails rather than
queue when the channel is full or closed, or when the factory declares no
`control`.

#### Test the feed with the conformance kit

The plugin SDK's **conformance kit** checks a plugin against the rules every
production plugin follows, without a running host. It has a suite for each
role. Enable the SDK's `test-support` feature in the plugin's development
dependencies, as the starter's `Cargo.toml` does, and build a suite from
`drasi_plugin_sdk::testing`. For a source, `SourceConformance::new(&factory,
id)` takes the factory and a component UUID as a string. The suite builds the
source as a Host does, binding the Host services the factory declares from
test doubles; the feed declares none. A **probe**, a type the test writes,
makes the source's upstream produce one event when the suite asks: a
`SourceProbe` returns `Offer::Accepted` when the source took the event, or
`Offer::Refused`. Stockroom's test of the feed
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#feed-conformance -->
```rust
/// Offers one change by saving the stock file with a new quantity, as a
/// reader does. The feed can't refuse it: a change saved while the feed is
/// paused or stopped waits in the file until the feed reads it again.
struct StockFile {
    path: PathBuf,
    quantity: std::sync::atomic::AtomicI64,
}

#[async_trait::async_trait]
impl SourceProbe for StockFile {
    async fn offer(&self, _configuration: &Value) -> anyhow::Result<Offer> {
        let quantity = self
            .quantity
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let products = json!([
            {"sku": "bolts", "quantity": quantity, "minimum": 5, "warehouse": "west"}
        ]);
        std::fs::write(&self.path, serde_json::to_vec(&products)?)?;
        Ok(Offer::Accepted)
    }
}

/// The source scenarios that apply to the feed. It has nothing to
/// initialize and no management, so `dispose_after_failed_initialize` and
/// `apply` don't apply. It declares no Host service, so the kit binds none.
#[tokio::test(flavor = "current_thread")]
async fn feed_passes_the_source_scenarios() -> anyhow::Result<()> {
    let suite = SourceConformance::new(&WarehouseFeedFactory, FEED)?;
    let directory = tempfile::tempdir()?;
    let probe = StockFile {
        path: directory.path().join("inventory.json"),
        quantity: 8.into(),
    };
    let polled = json!({"stream": "inventory", "path": probe.path, "pollIntervalMs": 50});
    suite.lifecycle(polled.clone(), &probe).await?;
    suite.cancelled_start(polled.clone(), &probe).await?;
    suite.erase(polled).await?;
    let feed = json!({"stream": "inventory", "path": "inventory.json"});
    suite.dispose_matrix(feed.clone()).await?;
    suite.configuration_round_trip(&[
        feed.clone(),
        json!({"stream": "inventory", "path": "east.json", "warehouse": "east", "pollIntervalMs": 50}),
    ])?;
    let with = |setting: Value| {
        let mut configuration = feed.clone();
        if let (Some(target), Value::Object(setting)) = (configuration.as_object_mut(), setting) {
            target.extend(setting);
        }
        configuration
    };
    suite.change_matrix(
        &feed,
        &[
            // The file and the warehouse decide what the feed publishes.
            (
                with(json!({"path": "east.json"})),
                Some(FingerprintChange::State),
            ),
            (
                with(json!({"warehouse": "east"})),
                Some(FingerprintChange::State),
            ),
            // The interval changes only how the feed runs.
            (
                with(json!({"pollIntervalMs": 50})),
                Some(FingerprintChange::Runtime),
            ),
            // The graph fills `stream`, which enters neither fingerprint.
            (
                with(json!({"stream": "other"})),
                Some(FingerprintChange::None),
            ),
            // An empty path is refused.
            (with(json!({"path": ""})), None),
        ],
    )
}
```

The test runs the source scenarios that apply to the feed. Each scenario is
a method of the suite, and each returns an error that names what failed:

- `lifecycle` drives the feed through its hooks in the graph's order:
  Initialize, a Stop before Start, Start, a second Start, which must be
  refused, Pause and Resume, a Drain stop, a restart, an Abort stop and a
  dispose that keeps state. Between them it asks the probe for a change and
  expects it on `next`. The probe saves the stock file with a new quantity,
  as a reader does. A source may refuse an event offered while it is paused
  or stopped; one it accepts must not be lost. The feed can't refuse a change
  saved to its file, so the kit checks that the change reaches `next` after
  Resume and after the restart: the feed reads the file again when the graph
  asks it for more.
- `cancelled_start` starts the feed with a Start that is already cancelled,
  which must fail with `cancelled`. After an Abort stop, it starts the feed
  again and offers one change, which must reach `next`. The feed's `start`
  refuses a cancelled Start
  ([Implement the lifecycle and erasure](#implement-the-lifecycle-and-erasure)).
- `erase` starts and stops the feed, then disposes it with
  `StateIntent::Erase` twice: a component that owns nothing completes an
  erasing dispose as a no-op, and a retry repeats safely.
- `dispose_matrix` builds the feed once for each of the six disposals a Host
  makes, the kit's `DISPOSE_MATRIX`, and checks that each ends a fresh,
  initialized object: a shutdown, a removal that keeps state and one that
  erases it, a replacement that keeps state and one that erases it, and the
  disposal after a failed initialization. A replacement that erases state is
  the reset of a kind that cannot rebuild its state
  ([Change a component's configuration](#change-a-components-configuration)).
- `configuration_round_trip` builds the feed from each configuration and
  checks that `configuration()` returns it with the published defaults filled
  in, that building from that answer returns the same again, and that every
  key is lowerCamelCase.
- `change_matrix` gives the class of each proposed change by the fingerprints
  the factory declares, which is what the Host plans an update from
  ([Change a component's configuration](#change-a-components-configuration)). A case
  expects `Some(FingerprintChange::State)`, `Some(FingerprintChange::Runtime)`,
  `Some(FingerprintChange::None)` when neither fingerprint moves, or `None`
  when the factory must refuse the proposed configuration.

Two scenarios don't apply to the feed: `dispose_after_failed_initialize`
needs a configuration that builds but can't initialize, and the feed has
nothing to initialize; `apply` applies an update to a running component at a
Pause or a Stop through its management, and the feed has no management. Run
the feed's test:

```sh
cargo test --locked --features plugins feed_passes
```

```text
test extensions::conformance::feed_passes_the_source_scenarios ... ok
```

**Try it.** In [feed.rs](stockroom/src/extensions/feed.rs), delete
`.change(Runtime)` from the `pollIntervalMs` field and run the test again. It
fails:

```text
Error: the change to {"path":"inventory.json","pollIntervalMs":50,"stream":"inventory"} is Some(State), expected Some(Runtime)
```

An unmarked field is a state setting, so a running application would rebuild
the feed with its state reset for a new interval. Restore the mark.

The kit sees a source only from outside, through its hooks and its output, so
some rules are left to your own tests:

- **Numbering above the sequence floor.** The kit's Start passes no floors.
  Stockroom's `rebuilt_feed_and_model_continue_their_numbering` test, in
  [connect.rs](stockroom/src/connect.rs), rebuilds the feed in a running host
  and checks that its next change still reaches the supplier.
- **No work while paused.** The graph calls no `next` while a source is
  paused, so the kit can check only that nothing is lost. A source whose
  workers fetch on their own must stop them at a Pause.
- **What the kit can't reach:** no I/O in `declare` or `create`, stable
  element keys, a Drain that finishes the unit in flight, reconnection within
  the source's budget, credentials that are never stored, and an erasing
  dispose that removes only what the source owns.

The [source standard's tests](../../../components/sources/STANDARD.md#tests)
list the rest.

#### Check the source against its standard

The feed is a lesson; a production source does more. It reports a file it
cannot read through its status, takes its configuration from secrets where it
holds credentials, and has tests for each lifecycle path. The
[source standard](../../../components/sources/STANDARD.md) is the checklist a
production source meets: its reference implementations, packaging, the
lifecycle hook by hook with owned state and workers, output, Host services,
progress and catch-up, claims and fingerprints, configuration, management,
errors, tests and documentation.

**Summary.** A plugin is a set of factories built with the plugin SDK. A
source's factory publishes its configuration schema, declares the instance's
claims purely from its configuration and builds the component without doing
I/O; the graph fills in derived settings and plans updates from the schema's
change marks, and a component with management takes a change at a pause or a
stop. The source publishes through `next`, describes its data with a schema
reader, implements the lifecycle hooks and erases what it owns when it is
removed or reset. A source that re-reads its own history answers whether a
returning subscriber's position is still in it, and a component reports its
readiness through control messages. Stockroom links its plugin and loads it
through the Host SDK like any other, generates settings structs for programs
that write its components in Rust, and checks the feed with the plugin SDK's
conformance kit.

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

An error without a `DeliveryFailure` class is retried in place, forever, even
if you gave it a permanent `FailureKind`. Only a panic, an interruption or a
closed or broken plugin activation fails the reaction, so give a change that
can never be delivered the permanent class.

A retried input repeats the whole envelope: if a write fails partway, the lines
already written are written again. A real supplier interface deduplicates by an
identity it can trust, which the next section provides.
[Test the notifier with the conformance kit](#test-the-notifier-with-the-conformance-kit)
checks these classes with the SDK's conformance kit.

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

#### Deliver inputs in batches

The notifier writes each input as it arrives. A destination that takes many
changes at once, such as a bulk endpoint or a database transaction, costs less
when the reaction writes many inputs in one request. The factory declares
`HostServices::reaction_batching`, and the reaction returns its batch handler,
a `PluginReactionBatching`, from `PluginReaction::batching`. The handler's
`policy` gives the batch limits, and the Host collects inputs of one port into
a batch and calls the handler's `handle_batch` with it. The reorder notifier
with one append for each batch:

<!-- illustration: batched-reaction -->
```rust
use drasi_plugin_sdk::contracts::{
    ComponentDescriptor, DeliveryFailure, GraphChangeBatch, InputEnvelope, ReactionBatching,
    ReactionCompletion,
};
use drasi_plugin_sdk::{PluginComponent, PluginReaction, PluginReactionBatching};
use tokio::io::AsyncWriteExt;

struct BatchedNotifier {
    descriptor: ComponentDescriptor,
    path: std::path::PathBuf,
}

/// The factory's metadata declares the Host-collected batches.
fn batched_metadata(schema: &drasi_plugin_sdk::config::Schema) -> drasi_plugin_sdk::FactoryMetadata {
    drasi_plugin_sdk::FactoryMetadata::reaction(
        "stockroom.reaction/batched-notifier",
        schema,
        ReactionCompletion::Handled,
    )
    .with_capabilities(drasi_plugin_sdk::Capabilities {
        services: drasi_plugin_sdk::HostServices {
            reaction_batching: true,
            ..Default::default()
        },
        ..Default::default()
    })
}

impl BatchedNotifier {
    /// Appends one line for each change of `inputs`, in one write. A change
    /// it can't read never becomes readable, so that failure is permanent.
    async fn append(&self, inputs: &[InputEnvelope]) -> anyhow::Result<()> {
        let mut lines = String::new();
        for input in inputs {
            let batch =
                GraphChangeBatch::from_envelope(&input.envelope).map_err(DeliveryFailure::permanent)?;
            for change in batch.changes() {
                let row = match change.operation() {
                    "DELETE" => change.before_json(),
                    _ => change.after_json(),
                }
                .map_err(DeliveryFailure::permanent)?;
                lines += &format!("{} {}\n", change.operation(), row.unwrap_or_default());
            }
        }
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .await
            .map_err(DeliveryFailure::transient)?;
        file.write_all(lines.as_bytes())
            .await
            .map_err(DeliveryFailure::transient)?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl PluginComponent for BatchedNotifier {
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }

    fn configuration(&self) -> anyhow::Result<serde_json::Value> {
        Ok(serde_json::json!({ "path": self.path }))
    }

    drasi_plugin_sdk::passive_lifecycle!();
}

#[async_trait::async_trait]
impl PluginReaction for BatchedNotifier {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }

    /// The notifier handles the Host's batches itself.
    fn batching(&mut self) -> Option<&mut dyn PluginReactionBatching> {
        Some(self)
    }

    /// One input on its own: one the Host does not batch, or one input of a
    /// batch that failed permanently.
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.append(std::slice::from_ref(&input)).await
    }
}

#[async_trait::async_trait]
impl PluginReactionBatching for BatchedNotifier {
    /// Up to 64 inputs, 4096 changes or 1 MiB, waiting at most 250 ms for more.
    fn policy(&self) -> anyhow::Result<Option<ReactionBatching>> {
        Ok(Some(ReactionBatching {
            max_inputs: 64,
            max_operations: 4096,
            max_bytes: 1 << 20,
            max_delay_ms: 250,
        }))
    }

    async fn handle_batch(&mut self, inputs: Vec<InputEnvelope>) -> anyhow::Result<()> {
        self.append(&inputs).await
    }
}
```

`ReactionBatching` bounds a batch: `max_inputs` is a hard limit,
`max_operations` the number of changes at which the Host sends the batch,
`max_bytes` its encoded size and `max_delay_ms` the longest it waits for more
input. The Host never splits an envelope, and it still calls `handle` for an
input that travels alone: an empty, snapshot or progress-only envelope, or one
larger than `max_bytes`. A failed batch is classified as one input is. A
transient failure retries the same batch. A permanent one makes the Host deliver
the batch's inputs one at a time through `handle`, so that only the input that
can never be delivered meets the reaction's permanent-failure policy. A
configuration whose `policy` returns `None` receives every input on its own.
The handler is present exactly when the factory declares `reaction_batching`:
construction refuses a reaction whose `batching` answer disagrees with the
declaration (`reaction batch handler does not match its declared capability`).
A delivery reaction cannot declare batching: its deliveries are the Host's.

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

At every start the Host hands the reaction its input's starting state: the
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

#### Track deliveries with the Host's delivery runner

A reaction without delivery tracking completes a whole input or none of it. A
**delivery reaction** lets the Host's `DeliveryRunner` record the completion of each
operation, so that after a failure or a restart delivery resumes at the first
unfinished operation instead of repeating the input
([Chapter 13](#13-complete-business-work)). Its factory:

- declares `HostServices::delivery_reaction` as `DeliveryReactionMode::External`
  in its `Capabilities::services`, with `Handled` completion and no snapshot
  inputs;
- publishes `wire::kind_lists::delivery_reaction()` as its kind lists and
  returns `request.delivery_reaction(guarantee, policy)` from `declare`, where
  the guarantee is `ExactlyOnce` or `AtLeastOnce`;
- returns `Component::DeliveryReaction` with a component that implements
  `DeliveryHandler` instead of `PluginReaction`. The handler returns the same
  guarantee from `DeliveryHandler::delivery_guarantee`, whose default is
  `ExactlyOnce`.

`DeliveryHandler::handle` receives one `DeliveryItem` at a time: one operation
of an input envelope. Return success only after the destination has completed
the operation, and send the item's `id` with it: the ID is stable across
retries and restarts, so the destination can recognize a repeat. A recorded
completion cannot make a remote effect atomic: an effect that succeeded just
before a crash can repeat, which is why the destination deduplicates by the ID.

The guarantee decides how the Host delivers. Every delivery reaction's
`delivery` slot is bound to a store that provides `persistence`: the Host
requires it whatever the guarantee. `ExactlyOnce` keeps the runner's record in
that store and requires `exactlyOnceDelivery` of each input: a producer with a
durable output identity that can replay its output, over a lossless pipe
([Chapter 5](#declare-what-a-component-guarantees)). When that producer is a
continuous model, such as a persistent query, and the pipe is in memory, the
model confirms each output only once the reaction has handled it. After a
crash its replay then sends the output that was in flight again, and the
runner resumes it. The model handles one output at a time on that edge, so
its throughput follows the reaction's round trip and ledger writes. An
`AtLeastOnce` reaction bypasses the runner and reads any producer with an
output identity, including a volatile one. It keeps no record of its own: a
retried input delivers its operations again from the first, and the
destination drops the repeats by their IDs.

The SDK opens each batch with the handler's `delivery_guarantee`, and refuses
a volatile producer's input unless it is `AtLeastOnce`. A reaction that
declares `AtLeastOnce` but keeps the default therefore fails at its first
volatile input. One that offers both guarantees takes the guarantee from its
own `deliveryGuarantee` setting, as the stored-procedure reactions do, and
returns it from both places:

<!-- illustration: delivery-guarantee -->
```rust
use drasi_plugin_sdk::contracts::{
    DeliveryFailure, DeliveryGuarantee, DeliveryHandler, DeliveryItem,
};

/// Forwards each operation's delivery ID to a destination task.
struct Forwarder {
    /// The guarantee `declare` returned for this configuration.
    guarantee: DeliveryGuarantee,
    destination: tokio::sync::mpsc::Sender<String>,
}

#[async_trait::async_trait]
impl DeliveryHandler for Forwarder {
    fn delivery_guarantee(&self) -> DeliveryGuarantee {
        self.guarantee
    }

    async fn handle(&mut self, item: DeliveryItem<'_>) -> anyhow::Result<()> {
        // The destination drops a repeat by its ID.
        self.destination
            .send(item.id.to_string())
            .await
            .map_err(DeliveryFailure::transient)?;
        Ok(())
    }
}
```

The `drasi.reaction/http-delivery` and `drasi.reaction/grpc-delivery` kinds and
the stored-procedure reactions in the
[plugin catalogue](../../../docs/reference/plugins.md#reactions) are delivery
reactions; the webhook of Chapters 5 and 9, `drasi.reaction/http`, is not:
it completes each input as a whole. Their IDs differ too: the webhook's
`x-drasi-delivery-id` names an output position
(`{component}/{port}/{incarnation}/{sequence}.{ordinal}`), while a delivery
runner's `drasi-delivery-v1-…` ID is a digest of the operation it tracks.
`drasi.reaction/http-delivery` posts each batch to an endpoint that confirms
it. The reference endpoint, `HttpDeliveryEndpoint`, which an application
hosts itself, is its own crate,
[`drasi-http-delivery-receiver`](../../../components/http-delivery-receiver/README.md),
not part of the plugin: it runs a DrasiLib `DeliveryRunner` to record which
operations of each batch completed, and a plugin crate never depends on
DrasiLib.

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
    /// The Host's delivery runner tracks this reaction's operations.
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
        let line = reorder_line(change).map_err(|error| self.undeliverable(error))?;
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

`item.position` is the operation's **delivery position**: its delivery stream,
its batch's sequence, the operation within the batch and the batch's size.
For an at-least-once input over a volatile producer it also carries the
producer's epoch, and for a durable query producer its output generation, so a
destination that keeps positions to recognize operations it has already
applied keeps the whole position, or deduplicates by `item.id`; the stream,
sequence and operation alone repeat in a new epoch. `operation()` is the
operation's index in its envelope, so the handler decodes the envelope and
takes that one change. The failures are
classified as the notifier classifies them, with one difference for
`onPermanentFailure: skip`: a delivery reaction settles an operation it can
never deliver itself, recording the skip with any progress its destination
keeps, and returns `DeliveryFailure::skipped`. The runner then records the
operation as completed, and the graph counts the skip. A plain
`DeliveryFailure::permanent` under `skip` fails the reaction, and so does a
skipped failure under `stall`. The supplier's file keeps no progress, so the
tracked notifier only reports the skip, under `skip` alone:

<!-- excerpt: stockroom/src/extensions/tracked.rs#tracked-skip -->
```rust
impl TrackedNotifier {
    /// A change no retry can deliver. Under `skip` the notifier settles it
    /// itself: the supplier's file keeps no progress to record the skip in,
    /// so the failure reports the operation as skipped, and the runner
    /// records it as completed.
    fn undeliverable(&self, error: anyhow::Error) -> DeliveryFailure {
        match self.configuration.on_permanent_failure {
            PermanentFailurePolicy::Skip => DeliveryFailure::skipped(error),
            PermanentFailurePolicy::Stall => DeliveryFailure::permanent(error),
        }
    }
}
```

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
`Component::TransactionalDeliveryReaction`, return
`request.delivery_reaction(DeliveryGuarantee::ExactlyOnce, policy)` from
`declare`, and implement
`PluginTransactionalDeliveryReaction::handle(&self, item, context)`, writing
only through the `HostTransactionContext` it receives: its `get`, `put` and
`remove` and its element operations, as Chapter 13's handler writes through
its `TransactionContext`. Such a reaction has no
workers, no external effects, no control or readiness and no commit of its
own, supports only `onPermanentFailure: stall`, and delivers exactly once.
Stockroom's saved reorders are this pattern, built in process
([Commit local business state with completion](#commit-local-business-state-with-completion)).

#### Test the notifier with the conformance kit

The conformance kit of
[Test the feed with the conformance kit](#test-the-feed-with-the-conformance-kit)
drives the factory of a plain reaction, one that is not a delivery reaction,
through the scenarios every production reaction passes.
`ReactionConformance::new(&factory, id, inputs)` builds a suite for it: `id` is the component UUID as a string, and `inputs` are the input
bindings the reaction is constructed with. Its `ReactionProbe` builds inputs
(`input`), waits for deliveries (`expect_delivered`) and, when it can, makes
the destination fail (`set_available`). Stockroom's probe for the notifier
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
[Handle each change and classify its failures](#handle-each-change-and-classify-its-failures),
so the kit can check that the notifier's failure is transient and that the
same input succeeds once the file is writable. The suite runs on both Tokio
runtime flavors:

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

/// The notifier takes no batches, has nothing to initialize and has no
/// management, so `batching`, `dispose_after_failed_initialize` and `apply`
/// don't apply.
#[tokio::test(flavor = "current_thread")]
async fn notifier_retries_and_disposes() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (probe, configuration) = supplier(&directory);
    let suite = suite()?;
    suite.cancelled_start(configuration.clone(), &probe).await?;
    suite
        .retry_after_failure(configuration.clone(), &probe)
        .await?;
    suite.dispose_matrix(configuration.clone()).await?;
    // The notifier owns nothing, so erasing it is a no-op: the reorders file
    // is its output, which deleting the reaction keeps.
    suite.erase(configuration.clone()).await?;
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
```

- `lifecycle` checks a stop before start, start, a refused second start,
  delivery, a pause that succeeds or returns `unsupported` (the Host calls no
  `handle` while a reaction without workers of its own is paused), Drain and
  Abort stops, a refused input while stopped, restart and disposal.
- `cancelled_start` starts the notifier with a Start that is already
  cancelled, which must fail with `cancelled`, then hands it an input, which
  it must refuse, because the notifier is not running. After an Abort stop it
  starts the notifier again and expects a delivery. The notifier's `start`
  returns `LifecycleError::cancelled()` when its Start is already cancelled.
- `retry_after_failure` makes the destination unavailable, checks that the
  failed input is a transient failure, and that a later attempt delivers it
  without a restart.
- `dispose_matrix`, `erase`, `configuration_round_trip` and `change_matrix`
  check what they check for the feed. The notifier owns nothing outside the
  graph, so erasing it is a no-op: the reorders file is its output, which
  outlives the reaction. Both of the notifier's settings are runtime
  settings: it keeps no state.

A reaction that takes the Host's batches also runs
`batching(configuration, &probe, size, delivered)` with a
configuration whose `policy` collects batches. The scenario checks the policy
against the bounds and that it collects at least `size` inputs, hands the
reaction one batch of `size` inputs through `handle_batch`, and expects the
probe to see `delivered` deliveries. The batched notifier of
[Deliver inputs in batches](#deliver-inputs-in-batches) is an illustration
with no factory in Stockroom's plugin, so Stockroom has no batching test.
`dispose_after_failed_initialize` and `apply` don't apply either: the
notifier has nothing to initialize and no management. Run the suites:

```sh
cargo test --locked --features plugins notifier_
```

```text
test extensions::conformance::notifier_lifecycle_current_thread ... ok
test extensions::conformance::notifier_retries_and_disposes ... ok
test extensions::conformance::notifier_lifecycle_multi_thread ... ok
```

The order of the lines varies.

**Try it.** In [notifier.rs](stockroom/src/extensions/notifier.rs), delete the
check in `start` that refuses a second start, and run the suites again. Both
lifecycle tests fail with
`Error: a second start must be refused while running`: a linked component
refuses a start it is already in. Restore the check.

The kit drives a reaction only through its hooks, so some rules are left to
your own tests:

- **Delivery reactions.** The kit builds only plain reactions. It refuses a
  delivery reaction with `factory did not create a plain reaction`, because
  the Host's delivery runner drives one. Run `change_matrix` for it, and test
  its delivery in a running graph, as Stockroom's
  `tracked_notifier_resumes_on_its_ledger` and
  `tracked_notifier_settles_a_skip` tests do in
  [connect.rs](stockroom/src/connect.rs).
- **What the destination sees:** idempotency keys and delivery IDs,
  requests split the same way on every attempt, what `skip` settles, and a
  `handle` future dropped in the middle of a write that leaves the reaction
  consistent.

The [reaction standard's tests](../../../components/reactions/STANDARD.md#tests)
list the rest.

#### Check the reaction against its standard

The notifier and the reorder list print what they write so that you can watch
them; a production reaction writes its operator output through the `log`
facade instead. The [reaction standard](../../../components/reactions/STANDARD.md)
is the checklist a production reaction meets: its shape, packaging and kind,
the factory, configuration, its declaration, lifecycle, input decoding, its
delivery profile and delivery failures, delivery reactions and Host-collected
batches, starting state, declared services, owned state and erasure,
management, operator output, tests and documentation.

**Summary.** A reaction declares its completion, and `handle` returns only when
that completion is true. It classifies each failure: transient failures are
retried with the same input, and permanent ones follow `onPermanentFailure`. A
reaction whose destination takes many changes at once can receive batches the
host collects. A reaction that keeps current results declares a snapshot input
and receives its input's starting state at every start. A delivery reaction lets
the Host record each operation's completion and gives the destination a stable
delivery ID; a transactional one commits its effects and their completion
together in the host's transaction. The conformance kit drives a plain
reaction through its lifecycle, a cancelled start, a retried failure and its
configuration.

### 22. Write a Continuous Model plugin

At the end of this chapter Stockroom's own continuous model,
`stockroom.continuous-model/reorder-priority`, replaces the query: it keeps one `Reorder` node
for each product below its minimum and marks the urgent ones, and
`stockroom.continuous-model/stored-priority` does the same on the SDK's stateful runtime, with
reorders that survive a restart. You will know how a continuous model keeps
state, numbers its output and is updated.

#### Prioritize reorders

[priority.yaml](stockroom/priority.yaml) connects three of Stockroom's kinds,
the feed, the model and the notifier:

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
    /// The input positions this activation's starting state already covers.
    cuts: BoundedBootstrapCuts,
    /// This activation's starting state has been loaded, or none is
    /// configured.
    initialized: bool,
    /// Started and not stopped since, so a second start is refused.
    running: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Reorder {
    quantity: i64,
    minimum: i64,
    priority: &'static str,
}
```

The model keeps every product's stock, keyed by the element's ID (the SKU),
because an update can carry only some properties, and the reorders it has
published, so that it can say what changed. Each output keeps the time of the
input change it came from, its `effective_from`
([Chapter 2](#supply-meaningful-time)), never a counter.
This state is in memory: a new object starts empty, unless it first loads its
input's current state; `cuts` and `initialized` serve that
([Start from the input's current state](#start-from-the-inputs-current-state)).

#### Transform input into output changes

The graph calls `transform` with one input envelope at a time and forwards what
it returns:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-transform -->
```rust
#[async_trait]
impl PluginContinuousModel for ReorderPriority {
    fn bootstrap_input(&mut self) -> Option<BootstrapInput<'_>> {
        Some(BootstrapInput::Bounded(self))
    }

    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        anyhow::ensure!(
            input.port == PortId::input(),
            "unknown input port {}",
            input.port
        );
        // The starting state already holds what this input carries.
        if self.cuts.covers(&input.envelope)? {
            return Ok(Vec::new());
        }
        let changes: Vec<_> = GraphChangeCodec::decode_changes(&input.envelope)?
            .iter()
            .filter_map(|change| self.apply(change))
            .collect();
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

`transform` refuses an input port it does not have, skips an input its
starting state already covers, and passes each change to `apply`:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-apply -->
```rust
impl ReorderPriority {
    /// Applies one input change to the products and reorders, and returns
    /// the change to the model's output, if any.
    fn apply(&mut self, change: &SourceChange) -> Option<SourceChange> {
        // Products are keyed by the element's ID, the SKU, so an update that
        // carries only some properties still finds its product. Each output
        // keeps the input change's time.
        let (sku, stock, time) = match change {
            SourceChange::Insert { element }
            | SourceChange::Update { element, .. }
            | SourceChange::Replace { element } => {
                let metadata = element.metadata();
                let sku = metadata.reference.element_id.to_string();
                let previous = self.products.get(&sku).copied().unwrap_or_default();
                let stock = Stock {
                    quantity: integer(element, "quantity").unwrap_or(previous.quantity),
                    minimum: integer(element, "minimum").unwrap_or(previous.minimum),
                };
                self.products.insert(sku.clone(), stock);
                (sku, Some(stock), metadata.effective_from)
            }
            SourceChange::Delete { metadata } => {
                let sku = metadata.reference.element_id.to_string();
                self.products.remove(&sku);
                (sku, None, metadata.effective_from)
            }
            SourceChange::Future { .. } => return None,
        };
        let reorder = stock
            .filter(|stock| stock.quantity < stock.minimum)
            .map(|stock| self.reorder(stock));
        let output = match (self.reorders.get(&sku), reorder) {
            (None, Some(new)) => SourceChange::Insert {
                element: self.element(&sku, &new, time),
            },
            (Some(old), Some(new)) if old != &new => SourceChange::Replace {
                element: self.element(&sku, &new, time),
            },
            (Some(_), None) => SourceChange::Delete {
                metadata: self.metadata(&sku, time),
            },
            _ => return None,
        };
        match reorder {
            Some(new) => self.reorders.insert(sku, new),
            None => self.reorders.remove(&sku),
        };
        Some(output)
    }
}
```

For each product `apply` works out whether a reorder is needed and compares the
result with the published one, returning an `Insert` for a new reorder, a
`Replace` for a changed one and a `Delete` for one that is no longer needed.
Back in `transform`, `derive_changes` encodes the output with the input's
metadata, and `GraphProducerProgress::annotate` marks it with the model's
position: its producer identity and sequence. A subscriber uses that position
to order the model's output and to recognize a repeat. The graph stamps an
output that its producer leaves unmarked, as it does the feed's; a continuous
model marks its own output so that its subscribers can rely on consecutive
numbering, for example to skip input that a starting state already covers. `bootstrap_input`, the
first method of the implementation, belongs to the starting state too.

#### Declare the model and its identity

`FactoryMetadata::continuous_model` declares one graph-change input, `in`, and
one output, `out`:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-factory -->
```rust
pub(crate) struct ReorderPriorityFactory;

impl Factory for ReorderPriorityFactory {
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::continuous_model(REORDER_PRIORITY, &schema())
            .with_capabilities(Capabilities {
                // The input's current state arrives on `in` at every start,
                // when the derived `bootstrap` setting asks for it.
                bounded_bootstrap: Some(PortId::input()),
                bootstrap_optional: true,
                ..Capabilities::default()
            })
            // Each Reorder node is keyed by this component's ID and the SKU.
            .with_record_namespace(RecordNamespace::ComponentId)
            .with_kind_capabilities(kind_lists::volatile_continuous_model())
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        schema()
    }

    /// The model keeps its state in memory, so its output carries a new
    /// volatile identity every time it is built. Its input initializes from
    /// the producer's current state exactly when `bootstrap` is on.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        let configuration: Configuration =
            serde_json::from_value(request.request.configuration.clone())?;
        Ok(request.volatile_continuous_model().with_relations(
            ComponentDescription::undeclared().with_upstream_initial_state(configuration.bootstrap),
        ))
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
            cuts: BoundedBootstrapCuts::default(),
            initialized: false,
            running: false,
        };
        Ok(Component::ContinuousModel(Box::new(model)).into())
    }
}
```

The model keeps its state in memory, so a rebuilt model begins a new
incarnation, and after a process restart it numbers its output from 1.
Inside a running host it continues the output's numbering from the floor the
host reports, as the feed does: its `start` raises its counter to
`output_sequence_floors()`. `request.volatile_continuous_model()` declares a
**volatile** producer identity, new on every construction. The capabilities and
the description `declare` adds are for the starting state. The kind lists come
from `kind_lists::volatile_continuous_model()`, and every claim a declaration
makes must lie within them. `with_record_namespace(RecordNamespace::ComponentId)`
states that the records on its output carry the model's component ID as their
namespace, as the `Reorder` nodes do. This model's records are new elements
derived from its input, so they take a namespace of their own rather than the
input's: its component ID, as for a source plugin
([Chapter 2](#describe-entities-not-query-results)). A model that passes its
input's elements on, such as the view or the middleware, declares
`RecordNamespace::FromInput` instead, and a query's records carry its output
dataset (`RecordNamespace::OutputDataset`, Chapter 4). Call
`with_record_namespace` after `with_ports` and `with_capabilities`: it applies
to the ports declared so far, and `with_capabilities` replaces it.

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
        // A second start while running is a host error, not a no-op.
        if self.running {
            return Err(anyhow::anyhow!("the reorder-priority model is already running").into());
        }
        // A model rebuilt in a running host continues its output's numbering.
        if let Some(floor) = context.output_sequence_floors().get(&PortId::output()) {
            self.sequence = self.sequence.max(*floor);
        }
        if self.identity.is_none() {
            self.identity = Some(GraphProducerIdentity::volatile(
                self.scope.0.clone(),
                self.scope.1.clone(),
                self.descriptor.id().clone(),
                self.configuration.stream.clone(),
                context.output_incarnation(&PortId::output())?,
            )?);
        }
        // With a starting state, every activation rebuilds from it: the
        // graph delivers the input's current state before any live input.
        self.cuts = BoundedBootstrapCuts::default();
        self.initialized = !self.configuration.bootstrap;
        if self.configuration.bootstrap {
            self.products.clear();
            self.reorders.clear();
        }
        self.running = true;
        Ok(())
    }

    async fn stop(&mut self, _context: &StopContext) -> LifecycleResult {
        self.running = false;
        Ok(())
    }
}
```

`GraphProducerIdentity::volatile` takes the instance and graph the numbering
belongs to, then the component, its output stream and the output's
incarnation. The factory keeps the instance and graph IDs from the create
request's `scope`; a request without one, such as a direct test, gets the
placeholder `"volatile"`. `StartContext::output_incarnation` is the
incarnation the graph assigned the output. A plugin never chooses one, and
the same object gets the same value at every start, so the identity is kept
across a stop and a start. With a starting state, `start` also clears the
products and reorders, so that each activation rebuilds them from the input.
`running` makes `start` refuse a second start while the model runs, as the
notifier's does: the graph never starts a running component again, so a
second start is a host error
([Test the models with the conformance kit](#test-the-models-with-the-conformance-kit)).

#### Plan updates from fingerprints

`urgentPercent` is the only setting a definition writes; `stream` and
`bootstrap` are derived:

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
            "bootstrap",
            Boolean,
            false,
            "Load the input's current state at every start, before live input.",
        )
        .default(false)
        .derived(DerivedSetting::Bootstrap),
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
model with a new one. The model is not built on the SDK's stateful runtime, so
the Host cannot rebuild its state and the plan is a `Reset`: the old object is
disposed with `DisposeReason::Replacement` and `StateIntent::Erase`, and the
new one starts without its products and reorders and reads on from where the
old one stopped. A `runtime` mark would say that the value changes how
the object runs but not what it emits, like the feed's `pollIntervalMs`: the
graph builds the object again and treats what was published as still valid. A
`live` mark would let the running object take the value, which needs
`Capabilities::management`, its `update_modes` and a `PluginManagement` that
applies it ([Take a change while the component runs](#take-a-change-while-the-component-runs)).
Mark a field only as weak as its effect on the output allows.

**Try it.** Stop Stockroom, set `urgentPercent` to 20 in `priority.yaml`,
restore quantity 8, delete `reorders.txt` and run the lesson again. Set the
quantity to 2: the reorder is `normal`, because 2 is not below 20% of 5.
Set `urgentPercent` back to 50 when you finish; the starter's tests read
`priority.yaml`. Fingerprints are also why a predictable component ID changes
with such a setting: the model is a different component.

#### Start from the input's current state

The model keeps its products and reorders in fields, so an object built again
starts with neither. It can rebuild them from its input instead. At every
start, before any live input, the graph delivers the producer's current state
on the edge, as a bootstrap session, and the model loads it as its starting
state. A volatile continuous model that rebuilds from its producer's records
at every start, and skips the live input those records already cover, is a
**bounded** model. The factory above names its input (`in`) in
`Capabilities::bounded_bootstrap` and adds `bootstrap_optional`, because a
definition decides whether to ask for a starting state. The Host adds a
`bootstrap` port for `in` (Chapter 11) and hands its session to the model's
`PluginBootstrapInput`. DrasiLib turns the derived `bootstrap` setting on when
the entry names a bootstrap provider. It also turns it on when the entry has
inputs, unless the entry sets `bootstrap: none`. `declare` passes the setting
on with `ComponentDescription::with_upstream_initial_state`.
The model returns its handler from `PluginContinuousModel::bootstrap_input` and
implements `PluginBootstrapInput`:

<!-- excerpt: stockroom/src/extensions/priority.rs#priority-bootstrap -->
```rust
/// The input's current state, loaded at every start when the derived
/// `bootstrap` setting is on.
#[async_trait]
impl PluginBootstrapInput<BoundedBootstrapCuts> for ReorderPriority {
    fn bootstrap_status(&self) -> anyhow::Result<BootstrapStatus> {
        Ok(BootstrapStatus {
            configured: self.configuration.bootstrap,
            complete: !self.configuration.bootstrap || self.initialized,
            reset_allowed: false,
        })
    }

    /// One batch of the starting state. The model learns the stock and its
    /// reorders but publishes nothing: a starting state is not a change.
    async fn bootstrap(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        anyhow::ensure!(!self.initialized, "the starting state is already loaded");
        for change in GraphChangeCodec::decode_changes(&input.envelope)? {
            self.apply(&change);
        }
        Ok(())
    }

    /// The whole starting state has arrived; `cuts` say which live input it
    /// already covers.
    async fn bootstrap_completed(&mut self, cuts: BoundedBootstrapCuts) -> anyhow::Result<()> {
        self.cuts = cuts;
        self.initialized = true;
        Ok(())
    }
}
```

`bootstrap_status` says whether the configuration asks for a starting state and
whether this activation has loaded it. The graph calls `bootstrap` with each
batch of the starting state, then `bootstrap_completed` once all of it has
arrived. A starting state is not a change, so the model learns the stock and
the reorders and publishes nothing. When the starting state is a producer's
output, such as a query's results, the completion's `BoundedBootstrapCuts`
hold the output position it reached, and `transform` skips the live input those
cuts cover, which the starting state already holds. A start discards the cuts
with the rest of the starting state.

The bounded profile is one of three, and a model declares at most one. With
`quiescent_bootstrap` the model takes its starting state while the graph is
quiescent, from a provider that only streams records. `durable_bootstrap` is
the stateful runtime's: the starting state completes in the same commit as the
model's stored state and input progress, and an interrupted load can resume or
be reset (`PluginDurableBootstrapInput`). The two volatile profiles require a
model without indexed processing, and neither accepts a paired provider, one
bound to source progress; use the stateful runtime's durable profile for that.
A bounded completion carries output cursors, not a source's watermarks.

A model that reads only some labels can say which: `declare` names them with
`ComponentDescription::with_bootstrap_labels`, and the Host sends them in
every bootstrap request the model makes, so a provider reads only those
elements. A query declares the labels of its query text this way; a model
that declares none asks for everything, as the reorder-priority model does.

The warehouse feed gives a starting state only when a bootstrap provider serves
it. In `priority.yaml` it has none, so the starting state is empty and the model
learns the products from the feed's first read; Chapter 23 writes a provider
and [starts the model from it](#give-new-subscribers-the-current-stock).

#### Know which producer each input reads

A model that needs to know which producer each input reads, to name it in its
output or to treat two producers' streams differently, receives the graph's
incoming edges, its **input bindings**: for each, the input port, the
producer's output and that output's stream. With
`Capabilities::input_binding_updates`, the graph calls the model's
`PluginInputBindings`, which `PluginComponent::input_bindings` returns, before
every start and before processing, with the current bindings:

<!-- illustration: input-bindings -->
```rust
use drasi_plugin_sdk::contracts::{InputBinding, OutputEndpoint, PortId, StreamId};
use drasi_plugin_sdk::PluginInputBindings;
use std::collections::BTreeMap;

/// Which producers each input reads, kept current by the graph.
#[derive(Default)]
struct InputProducers(BTreeMap<PortId, Vec<InputBinding>>);

#[async_trait::async_trait]
impl PluginInputBindings for InputProducers {
    /// The same bindings can arrive again, so each call replaces the last.
    async fn bind_inputs(&mut self, bindings: &[InputBinding]) -> anyhow::Result<()> {
        self.0.clear();
        for binding in bindings {
            self.0
                .entry(binding.input_port.clone())
                .or_default()
                .push(binding.clone());
        }
        Ok(())
    }
}

impl InputProducers {
    /// The producer whose output an envelope on `port` and `stream` came from.
    fn producer(&self, port: &PortId, stream: &StreamId) -> Option<&OutputEndpoint> {
        self.0
            .get(port)?
            .iter()
            .find(|binding| &binding.stream == stream)
            .map(|binding| &binding.output)
    }
}
```

A factory that needs the bindings to construct the component declares
`binds_inputs` instead. They then arrive in `CreateRequest::inputs`, the graph
holds the component's creation until every incoming output has a declared
stream, and it builds the component again when the bindings change. The
reorder-priority model reads one input and needs neither.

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
`continuous_model::HostState` keeps your logic's durable state in the host
element index, beside the runtime's own: the current image of each input and
named private tables, through the `continuous_model::ModelState` trait. The
view and geometry models keep their state this way.
The Host requires `indexedState` from the resource bound to `processing`. The
[stateful continuous model](../../../components/continuous-models/STANDARD.md#stateful-continuous-models)
section of the standard lists the hooks, the Host state and the update rules
the runtime applies, and
[the stateful runtime's shared options](../../../components/continuous-models/STANDARD.md#the-stateful-runtimes-shared-options)
lists the settings every such model shares.

Stockroom's `stockroom.continuous-model/stored-priority`
([stored_priority.rs](stockroom/src/extensions/stored_priority.rs)) is the
reorder-priority model on the runtime. Its schema adds the runtime's shared
settings (`bootstrap`, `volatile`, `recovery`, `outboxCapacity` and the
others), `continuous_model::configuration_fields(retention)`, to its own. The
`OutputRetention` says how many committed outputs the model retains for
replay when `outboxCapacity` is unset (at least one), and whether an in-place
update can raise it (`live`); `OutputRetention::default()` retains one, and a
change of it rebuilds the model and keeps its state:

<!-- excerpt: stockroom/src/extensions/stored_priority.rs#stored-configuration -->
```rust
/// The model's own settings, then the runtime's shared ones: `bootstrap`,
/// `volatile`, `recovery`, `outboxCapacity` and the rest.
fn schema() -> Schema {
    Schema::new(
        [
            Field::new(
                "stream",
                ValueType::String,
                true,
                "The stream of the `out` port.",
            )
            .derived(DerivedSetting::Stream),
            Field::new(
                "urgentPercent",
                ValueType::Integer,
                false,
                "A reorder is urgent when the quantity is below this percentage of the minimum.",
            )
            .default(urgent_percent())
            .minimum(1)
            .maximum(100),
        ]
        .into_iter()
        .chain(continuous_model::configuration_fields(
            OutputRetention::default(),
        )),
    )
}
```

The runtime parses its shared settings itself, so the model parses only its
own and first removes the runtime's fields, whose names
`continuous_model::OPTION_FIELDS` lists; its `deny_unknown_fields` parser
would otherwise refuse them (`unknown field `bootstrap``):

<!-- excerpt: stockroom/src/extensions/stored_priority.rs#stored-parse -->
```rust
impl Configuration {
    /// The model's own settings; the runtime parses its shared ones.
    fn parse(configuration: &serde_json::Value) -> anyhow::Result<Self> {
        let mut fields = configuration
            .as_object()
            .context("the configuration must be an object")?
            .clone();
        for field in continuous_model::OPTION_FIELDS {
            fields.remove(field);
        }
        let configuration: Self = serde_json::from_value(serde_json::Value::Object(fields))?;
        ConfigurationRefusal::ensure(
            (1..=100).contains(&configuration.urgent_percent),
            "urgentPercent",
            "urgentPercent must be 1 to 100",
        )?;
        Ok(configuration)
    }
}
```

Its factory publishes the runtime's capabilities and builds a
`StatefulContinuousModel` around its logic:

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
`urgentPercent` rebuilds the reorders instead of mixing two thresholds.
`continuous_model::validate_reconstruction` refuses an approved rebuild
(`Rebootstrap` or `Reset`) whose data policy does not match the configured
`bootstrap`, and accepts a recreation that keeps the state (`Preserve`), as a
stateful component's `create` must. The logic implements the four required
hooks, `open`, `prepare`, `evaluate` and `project`, and `bind`, which binds
its `HostState` to each operation; the others keep their defaults. A model
whose factory declares management (`continuous_model::capabilities(true)`)
also returns its in-place updates from `updates`: a
`continuous_model::ContinuousModelUpdates` whose `plan_update` plans a change
and `apply_update` applies it. The runtime's management handler is present
exactly when `updates` is, and construction refuses a difference from the
declaration. Of the trait's associated types, `State` is the
private state opened over the host's stores, `Prepared` a decoded batch and
`Evaluation` what evaluating it produced; the `scope`, `source`, `phase` and
`observations` parameters serve models that tell their inputs apart or report
query telemetry, and this one ignores them. It keeps no state in its fields:
each product's latest image is in its `HostState`, and each reorder in a named
table:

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
`reorder-priority` offers no starting state on its output: whatever it loads
at a start, a subscriber that starts with it gets none of its reorders. Delete
`state/stored` to start afresh.

**Alternative: relay the input's starting state.** A stateless model, such as
a mapper or a filter, can still let its subscribers start from current
contents: it relays its input's starting state through itself. Its metadata declares
each output that projects an input in `Capabilities::output_projections`
(output to input), and its `declare` names the relay with
`ComponentDescription::with_relayed_starting_state(output, input)`. The SDK
refuses a relay that is not one of the declared projections
(`kind … declares a relay it does not project`). The
[Continuous Middleware](../../../components/continuous-models/middleware/README.md)
plugin's stateless kinds do this.

Time-driven work that must survive a restart negotiates `scheduled_processing`
beside indexed processing. Use `HostProcessingContext` to request, replace or
cancel work, then claim and explicitly complete due work.
`HostProcessing::scheduling()` returns the scheduling observer when the factory
negotiated it. The factory declares `Capabilities::wakeups` with
`scheduled_processing`, and the component returns its wakeup handler, a
`PluginWakeups`, from `PluginContinuousModel::wakeups`. The handler's
`wakeup_source` returns the observer's `wakeup_source()`, which the SDK reads
once, at construction, so the graph wakes the component when work is due, and
its `on_wakeup` processes the due work.
Requests, state and retained output commit together, so only committed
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

Graph changes, including a query's results, which are graph nodes too, use the
standard graph-change codec. A custom binary continuous model can instead define
a `SchemaDescriptor` and executable `RecordValidator`. Validate both identity
and payload; image-less deletions still need identity validation.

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
complete custom-binary source, continuous models and a collecting reaction,
written as in-process components; a plugin registers the same schema in its
`PluginDefinition` and declares it on its ports.
Custom records connect directly to ports declaring the same schema. They do not
become query graph elements without a codec or an intentional conversion step,
because a query's input port declares graph-change.

#### Retain output until it is delivered

Durable producers bind their output destinations and confirm delivery.
Confirmation follows acceptance by every outgoing branch, not downstream
business handling. Retain unfinished output after failure or cancellation. A
continuous model declares `Capabilities::durable_output`, which needs
`indexed_processing`, `committed_input_progress` and `startup_continuation`
with `continuations`. It returns a `PluginDurableOutput` handler from
`durable_output`: `delivery_completed` trims output that every destination has
accepted, and `resume_delivery` marks retained output for replay once the Host
has bound the destinations again. For the declared continuations it returns a
`PluginContinuations` handler from `continuations`, whose
`has_pending_emissions` reports output still to emit and whose
`continue_transform` emits the next part; the Host finishes them before it
accepts another input. The stateful runtime implements all of this for its
logic.

#### Test the models with the conformance kit

The kit's suite for a continuous model,
`ContinuousModelConformance::new(&factory, id, inputs)`, builds the model as a
Host does, bound to `inputs`, the graph's bindings of its input ports, and
drives it through its hooks and `transform`. Its probe is a `ModelProbe`:
`input(sequence)` builds one input envelope numbered `sequence`, and
`check_outputs`, which is optional, checks what `transform` returned for it.
Stockroom's probe gives the model the bolts at a falling quantity, far below
their minimum, so that each input changes their reorder
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#model-conformance -->
```rust
/// The feed's bolts at a falling quantity, far below their minimum, so that
/// every input changes their reorder and the model emits.
struct FallingStock;

impl ModelProbe for FallingStock {
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> {
        let mut properties = ElementPropertyMap::new();
        properties.insert("sku", ElementValue::String(Arc::from("bolts")));
        properties.insert("quantity", ElementValue::Integer(10 - sequence as i64));
        properties.insert("minimum", ElementValue::Integer(40));
        let element = Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new(FEED, "bolts"),
                labels: Arc::from([Arc::from("Product")]),
                effective_from: sequence,
            },
            properties,
        };
        Ok(InputEnvelope {
            execution_context: Default::default(),
            port: PortId::input(),
            envelope: GraphChangeCodec::encode_changes(
                &[SourceChange::Insert { element }],
                StreamId::try_new("inventory")?,
                sequence,
                None,
            )?,
        })
    }

    /// Each input changes the bolts' reorder, so it gives one output.
    fn check_outputs(
        &self,
        sequence: u64,
        outputs: &[drasi_plugin_sdk::contracts::OutputEnvelope],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(outputs.len() == 1, "input {sequence} gave {outputs:?}");
        Ok(())
    }
}

fn model_inputs() -> anyhow::Result<Vec<InputBinding>> {
    Ok(vec![InputBinding {
        input_port: PortId::input(),
        output: OutputEndpoint::new(ComponentId::try_new(FEED)?, PortId::output()),
        stream: StreamId::try_new("inventory")?,
    }])
}

/// The volatile model through its hooks and `transform`, as the graph drives
/// it. It has nothing to initialize, no management and no transactions, so
/// `dispose_after_failed_initialize`, `apply` and `transactional` don't apply.
#[tokio::test(flavor = "current_thread")]
async fn reorder_priority_passes_the_model_scenarios() -> anyhow::Result<()> {
    let suite = ContinuousModelConformance::new(&ReorderPriorityFactory, MODEL, model_inputs()?)?;
    let model = json!({"stream": "reorders", "urgentPercent": 50});
    suite.lifecycle(model.clone(), &FallingStock).await?;
    suite.cancelled_start(model.clone(), &FallingStock).await?;
    suite.unknown_port(model.clone(), &FallingStock).await?;
    suite.dispose_matrix(model.clone()).await?;
    suite.erase(model.clone()).await?;
    suite.configuration_round_trip(&[
        model.clone(),
        json!({"stream": "reorders", "urgentPercent": 20, "bootstrap": true}),
    ])?;
    suite.change_matrix(
        &model,
        &[
            (
                json!({"stream": "reorders", "urgentPercent": 20}),
                Some(FingerprintChange::State),
            ),
            (json!({"stream": "reorders", "urgent": 20}), None),
        ],
    )
}

/// The stateful model's factory supplies what the runtime needs; the
/// runtime's own lifecycle needs the Host's indexed processing.
#[test]
fn stored_priority_declares_the_stateful_runtime() -> anyhow::Result<()> {
    let suite = ContinuousModelConformance::new(&StoredPriorityFactory, MODEL, model_inputs()?)?;
    suite.stateful_declaration(&json!({"stream": "reorders", "urgentPercent": 50}), false)?;
    let refusal = KindDeclarations::new(&StoredPriorityFactory)
        .refusal(json!({"stream": "reorders", "urgentPercent": 0}), &[]);
    anyhow::ensure!(
        refusal.field.as_deref() == Some("urgentPercent"),
        "{refusal}"
    );
    Ok(())
}
```

For the reorder-priority model:

- `lifecycle` drives the model through its hooks in the graph's order and
  transforms an input after Start, after Resume and after a restart. It checks
  that a second Start is refused, that every output is on a declared port,
  and that the restart keeps the model's producer identity and continues its
  sequence.
- `cancelled_start` starts the model with a Start that is already cancelled.
  A model whose start awaits nothing may succeed, as this one does; after a
  Stop, the model must start and transform.
- `unknown_port` hands `transform` an envelope on a port the model doesn't
  declare, which it must refuse with an error, and checks that the model
  transforms afterwards.
- `dispose_matrix`, `erase`, `configuration_round_trip` and `change_matrix`
  check what they check for the feed. `urgentPercent` is a state setting:
  every reorder the model holds was prioritized with it.

The stored model runs on the stateful runtime, whose lifecycle, recovery and
output need the host's indexed processing, which the kit doesn't imitate; the
other scenarios refuse a stateful factory. `stateful_declaration(&base,
live_retention)` checks what the factory supplies instead: the runtime's
capabilities and kind lists, its six shared options with `bootstrap`,
`volatile` and `publication` derived, the claims of each storage profile a
definition can bind (in memory, or persistent with atomic or non-atomic
publication), the change class of each shared option, and that the model
can't be built without indexed processing. The `false` says that the model
doesn't apply `outboxCapacity` in place. The test also checks the model's own
refusal of an `urgentPercent` of 0.

`KindDeclarations::new(&factory)` checks a declaration on its own. It checks
the kind's lists as the plugin's load does, and then declares instances the
way the SDK does when a definition is applied: `declare` returns the
declaration of a configuration, `refusal` the refusal of one the factory must
refuse, and `change` the class of a change, by the fingerprints. `claim_sets`
gives a declaration's provided and required claims, each as a set. Stockroom
checks the reorder-priority model's:

<!-- excerpt: stockroom/src/extensions/conformance.rs#model-declarations -->
```rust
/// The volatile model's claims, a refusal and the class of a change, checked
/// as the SDK checks every declaration.
#[test]
fn reorder_priority_declares_a_volatile_output() {
    let declarations = KindDeclarations::new(&ReorderPriorityFactory);
    let model = json!({"stream": "reorders", "urgentPercent": 50});
    let volatile = Claim::output(
        Capability::OutputIdentity(IdentityGrade::Volatile),
        PortId::output(),
    );
    assert_eq!(
        claim_sets(&declarations.declare(model.clone(), &[])),
        ([volatile].into(), Default::default())
    );
    // Every reorder the model holds was prioritized with the threshold.
    let threshold = json!({"stream": "reorders", "urgentPercent": 20});
    assert_eq!(
        declarations.change(model, threshold, &[]),
        FingerprintChange::State
    );
    let refusal = declarations.refusal(json!({"stream": "reorders", "urgent": 20}), &[]);
    assert!(
        refusal.message.contains("unknown field `urgent`"),
        "{refusal}"
    );
}
```

The model provides only its volatile output identity and requires nothing.
Run the models' tests:

```sh
cargo test --locked --features plugins -- conformance::reorder_priority conformance::stored_priority
```

```text
test extensions::conformance::reorder_priority_declares_a_volatile_output ... ok
test extensions::conformance::stored_priority_declares_the_stateful_runtime ... ok
test extensions::conformance::reorder_priority_passes_the_model_scenarios ... ok
```

The order of the lines varies.

**Try it.** In [priority.rs](stockroom/src/extensions/priority.rs), mark
`urgentPercent` with `.change(drasi_plugin_sdk::contracts::ChangeClass::Runtime)`
and run the tests again. Both of the reorder-priority model's tests fail:
`reorder_priority_declares_a_volatile_output` with
``assertion `left == right` failed``, `left: Runtime` and `right: State`, and
`reorder_priority_passes_the_model_scenarios` with
`Error: the change to {"stream":"reorders","urgentPercent":20} is Some(Runtime), expected Some(State)`.
A running application would keep reorders prioritized with the old threshold.
Remove the mark.

The kit can't reach every rule of a model:

- **The stateful runtime in a host.** Its lifecycle, recovery, replay and
  output readers need the host. Stockroom's `stored_priority_survives_a_restart`
  test, in [connect.rs](stockroom/src/connect.rs), runs the stored model in a
  host and restarts it (feature `persistence`).
- **Numbering above the sequence floor.**
  `rebuilt_feed_and_model_continue_their_numbering` rebuilds the
  reorder-priority model with the feed in a running host.
- **What the kit can't see:** a failed `transform` that leaves the state as it
  was, a source transaction never split across outputs, readers that do no
  I/O, what continuations, wakeups and a bootstrap profile do (the kit checks
  only that their handlers match the declaration), and no work while paused.

The
[continuous model standard's tests](../../../components/continuous-models/STANDARD.md#tests)
list the rest.

#### Check the model against its standard

The [continuous model standard](../../../components/continuous-models/STANDARD.md)
is the checklist a production continuous model meets: the three
implementations, packaging, the factory and its capabilities, configuration
and change marks, declaration, ports and namespaces, lifecycle, the stateful
runtime, output reads, bootstrap, durable output, transactional models,
management, errors and tests.

**Summary.** A continuous model keeps the state it needs, turns each input
envelope into output changes, and marks its output with its producer identity
and sequence. Its declaration states whether that identity is volatile or
durable, and its schema's change marks decide whether a new setting replaces
the model, rebuilds it or is taken in place. A volatile model can rebuild its
state at every start from its input's starting state through a bootstrap
input, and a model that must know its producers receives its input bindings. A
model whose state must survive a restart is built on the stateful runtime over
the host's indexed processing. The conformance kit drives a volatile model
through its hooks and `transform`, and checks what a stateful model's factory
supplies.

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
a **bootstrap session**, and the provider answers it with the file's products.
The feed's code takes no part in this. The Host gives every source plugin a
`bootstrap` input and a `snapshot` output, and relays each session from the
provider on the first to the subscriber on the second
([Connect a bootstrap provider](#connect-a-bootstrap-provider)),
so a source plugin writes no code for them. The query starts from those
products and then follows the feed's changes.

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

**Try it.** [snapshot-priority.yaml](stockroom/snapshot-priority.yaml) gives
the reorder-priority model of Chapter 22, which loads a starting state through
its bootstrap input, the same provider. Stop Stockroom, set the quantity to 3
and delete `reorders.txt`.

1. Run `priority.yaml`. Stockroom prints `reorder bolts: 3 on hand (normal)`
   as soon as it starts: the feed has no provider, so the model starts empty
   and the feed's first read is new to it. Stop it.
2. Run `snapshot-priority.yaml`. Stockroom prints nothing: the model loaded
   the low bolts as its starting state.
3. Restock to 8. Stockroom prints `cancel reorder bolts`.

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
        .default_description("every warehouse"),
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
        // A session is for one subscriber, named by the request's scope. The
        // SDK binds the provider to it and refuses any other.
        SubscriberScope::of_request(request, WAREHOUSE_SNAPSHOT)?;
        Ok(PluginBootstrapProvider::Quiescent(std::sync::Arc::new(
            WarehouseSnapshot {
                served: session.served()?.clone(),
                products: session.selects("Product"),
                configuration,
            },
        )))
    }
}
```

`describe` is pure, like a component factory's `declare`: it parses the
configuration and returns the provider's `BootstrapOutputDescription`. The
graph checks it against the receiving input when a definition is applied,
where a mismatch refuses the definition, and again when the bootstrap edge
binds:

| Field | Stockroom's answer | Meaning |
|---|---|---|
| `completion` | `Quiescent` | The provider streams records only; it reports no position at which the source's live changes take over |
| `pairing` | `None` | Any source can relay it except one whose coordination offer is `required`; a paired provider names the protocol of the one source family it serves |
| `namespace` | `ServedSource` | Its records belong to the source it serves, with that source's element IDs and output stream: the source whose `bootstrap` input it is connected to, or the one source its local subscriber reads |
| `identity` | `None` | It declares no element identity, so the graph does not compare its element IDs with the served source's |

`create` runs once for each session, with three arguments the graph fills:

- the `CreateRequest`, whose `id` is the subscriber the session is for and
  whose `scope` names that subscriber's instance and graph.
  `SubscriberScope::of_request` refuses a request without a valid scope. The
  SDK binds each provider to the subscriber it was created for and refuses
  any other, so a provider has no check of its own.
- the `BootstrapSession`: the **served source** (the source's component ID and
  stream, from the graph, never from configuration) and the labels the
  subscriber reads, which a query and any continuous model that declares
  them send with every bootstrap request.
  `session.selects("Product")` is false when the subscriber reads no
  `Product` nodes, and the provider then serves nothing; a subscriber that
  declares no labels reads everything.
- the subscriber's source progress (`HostSourceProgress`), only for a factory
  whose metadata sets `source_progress`. The warehouse snapshot leaves it
  off, so it refuses a progress binding.

`BootstrapFactoryMetadata::new(kind, &schema())` declares version 1 of the
kind and of its configuration schema, with every other field off, and fills
`details`, the description of each field, which the metadata publishes. Set a
field only when the provider needs it, with a struct update over `new`
(`BootstrapFactoryMetadata { source_progress: true, ..BootstrapFactoryMetadata::new(kind, &schema) }`).
`PluginDefinition` refuses an invalid combination when it is built, as it
refuses a schema field that is undescribed or not lowerCamelCase, and the SDK
refuses a `describe` answer that contradicts the metadata:

| Field | `new` gives | Set it when |
|---|---|---|
| `source_progress` | `false` | Each provider must read the subscriber's saved source positions (`HostSourceProgress`), as a durable provider does. A provider with source progress must declare a `Durable` completion |
| `pairing` | `None` | Never, in a `BootstrapFactory`: the definition refuses one that declares a pairing. A provider that one source family's coordinator opens is published as a `PairedBootstrapFactory`, whose metadata sets it with `source_progress` ([Pair a provider with its source](#pair-a-provider-with-its-source)) |
| `independent_state` | `false` | Opening a provider is a read-only, point-in-time read of current state that initializes nothing, so the graph may open a fresh one to read the served output's current state outside a subscriber's session. Only a quiescent factory without source progress or pairing may set it; the PostgreSQL, SQL Server and SQLite snapshot providers do |
| `fingerprint_version` | `1` | The meaning of the fingerprints computed from the schema's change marks changes (`with_fingerprint_version`). A changed version is a state change of every provider |

`create` does no I/O. The provider reads the file when the session asks for
the snapshot:

<!-- excerpt: stockroom/src/extensions/snapshot.rs#snapshot-provider -->
```rust
#[async_trait]
impl QuiescentBootstrapProvider for WarehouseSnapshot {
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

A quiescent provider implements `QuiescentBootstrapProvider`'s two hooks,
`snapshot` and `stop`. `snapshot` returns a `BootstrapSnapshot`: a stream of
graph-change envelopes on the served source's stream, and watermarks, which
a quiescent provider leaves empty. Each product is built exactly as the feed
builds it (`product_element` in [feed.rs](stockroom/src/extensions/feed.rs)),
so the snapshot's elements have the identity the feed's later changes have.
Like the feed's changes, they carry the time of the read, in Unix epoch
milliseconds. `stop`
finishes the provider's own cleanup; this one reads the file before it
returns the stream, so nothing is left running.

When `snapshot` returns an error, the session fails, and so does the
subscriber's start, with `bootstrap from <producer> failed: <reason>`. Only
the error's text crosses the session, not its failure kind, so the graph does
not retry that start. The feed treats an unreadable file differently: it keeps
its last products and reads again at the next poll, because a later read can
succeed. A provider has no later read, so it returns an error only when it
cannot serve the starting state at all.

**Try it.** In `snapshot.yaml`, set the provider's `path` (under
`bootstrapProviders`) to `missing.json` and run the lesson. Stockroom stops at
startup with `start component '…': bootstrap from … failed: …`, which names
the query, the feed and the provider by their component IDs and ends with the
missing file's `No such file or directory`. Restore the path.

#### Register the provider

A plugin publishes bootstrap factories beside its component factories:
Stockroom's `plugin()`, shown in
[Register and load the plugin](#register-and-load-the-plugin), passes
`vec![Arc::new(WarehouseSnapshotFactory)]` as the fourth argument of
`PluginDefinition::new_with_bootstrap`
([mod.rs](stockroom/src/extensions/mod.rs)). Its `with_providers` adds the
secret store and the identity provider of
[Chapter 24](#24-write-services-and-providers). The Host SDK wraps each loaded
bootstrap factory in a provider-node factory (`PluginBootstrapNodeFactory`),
and `PluginLibrary::register_factories` registers those beside the library's
component factories, so `stockroom.bootstrap-provider/warehouse-snapshot` is a kind a definition
can name in `bootstrapProviders`. A provider node has one `snapshot` output.
Connect it to a source's `bootstrap` input, as `snapshot.yaml` does, and the
source relays each subscriber's session to it. You can also connect it
directly to one query or continuous model as its local provider
([Choose where a query's initial data comes from](#choose-where-a-querys-initial-data-comes-from)),
when that subscriber reads exactly one source: a `ServedSource` provider's
records use that source's namespace, and the graph refuses the edge
(`BootstrapNamespace`) when the subscriber reads none or several.

#### Choose the provider's completion

Each session gets its own provider, of one of two kinds, and every hook of each
is required. The **subscriber** is the query, continuous model or reaction
whose `bootstrap` input requested the session:

| Provider | Trait | Contract |
|---|---|---|
| Quiescent | `QuiescentBootstrapProvider` | Streams records only: always ready, with no watermarks or completion state. It establishes no handover boundary, so its result is consistent only while writers are quiet |
| Durable | `DurableBootstrapProvider` | Prepares against the subscriber's saved bootstrap state, streams records, reports the handover boundary after which live changes resume, and returns state that the subscriber commits with that boundary |

The warehouse snapshot is quiescent. Nothing aligns the file the provider
reads with the changes the feed publishes: if the file changes while a subscriber starts,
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
| `recovery_reader` | The view of the subscriber's progress (`SourceProgressView`) the provider was given, unchanged |
| `stop` | Finishes the provider's own cleanup. A provider that reads its snapshot in a worker owns it with `SnapshotWorker` (`drasi_plugin_sdk::contracts::runtime::workers`) and returns `worker.stop().await`, which fails only for a worker still running at the timeout, and keeps it for a later stop: the run's own failure has already reached the snapshot stream |

The **watermarks** are the handover boundary: the source positions the snapshot
covers. The subscriber skips any live change within them, so a change is
neither lost nor applied twice.

The Host calls a plugin's durable provider in the order that
[Alternative: write an in-process bootstrap provider](#alternative-write-an-in-process-bootstrap-provider)
gives for an in-process one, and the same rules apply:

- A provider that creates external state writes its intent to the
  subscriber's `BootstrapState`, in `prepare` or `snapshot`, before it touches
  the external system, so that a restarted session finds what an interrupted
  one started
  ([persist external initialization intent](#persist-external-initialization-intent)).
  The state holds 1 to 65,536 bytes.
- `completion_state` is returned to the subscriber, which commits it together
  with the watermarks and its completed marker; nothing writes it earlier.
- A completed bootstrap is reused when the subscriber restarts healthy, so
  `has_pending_snapshot` returns `true` only when `prepare` found new work.
- A watermark must name a true position in the source's own output. A
  paired provider gets those positions from its source; the unpaired MySQL
  snapshot below knows none, so it reports no watermarks.
- `recovery_reader` returns exactly the progress view the provider was
  created with, or `None` for a factory without `source_progress`.

The [bootstrap provider standard](../../../components/bootstrap-providers/STANDARD.md)
names a reference implementation of each form: `drasi.bootstrap-provider/http`
(standalone and quiescent, with an owned reader), `sqlite-snapshot`
(quiescent, with a declared element identity), `mysql-snapshot` (standalone
and durable), `sqlite-coordinated` (paired with its source) and
`postgres-coordinated` (paired, with a handover intent and catch-up). Two of
them show the durable hooks above. The SQLite source's paired provider
(`impl DurableBootstrapProvider for Provider` in
[coordinator.rs](../../../components/sources/sqlite/src/coordinator.rs))
prepares against the subscriber's state and progress, reads the snapshot or a
catch-up, and returns the source's watermarks and completion state. The MySQL
snapshot provider (`MySqlSnapshot` in
[snapshot.rs](../../../components/bootstrap-providers/mysql/src/snapshot.rs))
is unpaired: it reports no watermarks or completion state, and declares a
durable completion so that `prepare` can answer `RefreshVolatile`, asking a
volatile subscriber that completed a snapshot before a restart for a fresh one.
The MySQL and SQL Server snapshot providers take only the settings a snapshot
shares with its source, published by the source's family as
`snapshot_options()` (the connection, credentials, TLS, tables, table keys and
protocol limits), plus their own, such as `labels`. A setting only the source
takes, such as MySQL's `startFrom` or SQL Server's `pollIntervalMs`, is
refused at its key.

#### Pair a provider with its source

A durable handover needs a position both the snapshot and the source's live
changes agree on, and only the source knows its own positions. A **paired**
provider is therefore opened by its source, not configured on its own:

- The source factory declares `HostServices::bootstrap_coordination`, which
  also needs `HostServices::source_progress` and cannot be combined with
  `component_state`. The factory returns a `SourceBootstrapCoordination`
  from `Factory::bootstrap_coordination`. Its `create_bootstrap_coordinator`
  builds one `PluginSourceBootstrapCoordinator` for the source, without I/O.
  The coordinator then constructs the source itself, with
  `create_source(request, control, live, services)` in place of
  `Factory::create`: `live` is the progress binding the source reads, and
  `services` are the other Host services bound for it, as `Factory::create`
  receives them, so a source that declares `credentials` gets its on-demand
  credentials when its definition names an identity. The coordinator also
  reports the protocol it implements (`protocol`, which must equal the one
  the source declares), opens the providers, and retires its own workers in
  `stop`.
- The source's `declare` offers the coordination in its description, with
  `ComponentDescription::with_coordination(BootstrapCoordination { protocol, required, catch_up })`:
  the protocol its coordinator implements, and whether only a paired
  provider may be connected (`required`, when the source publishes no live
  data before its coordinated snapshot). It offers it only for configurations
  that can coordinate, such as the SQLite source's
  `coordinatedSnapshot: true`. It also declares how it identifies its
  elements, with `with_element_identity`, which a provider's `identity`
  declaration must match.
- The paired provider's plugin publishes
  `PairedBootstrapFactory::new(kind, protocol)` as its factory. It takes no
  configuration and declares a durable completion in the served source's
  namespace; the graph refuses it on any source that does not offer the same
  protocol. It is a concrete type, not a `BootstrapFactory`: a definition's
  bootstrap list holds `BootstrapFactoryEntry` values, and a list that mixes
  it with unpaired factories converts each with `.into()`
  (`vec![BootstrapFactoryEntry::from(Arc::new(snapshot)), paired.into()]`).
  The definition refuses a `BootstrapFactory` that declares a pairing.

For each subscriber, the coordinator's `open(query, progress, labels)`
returns a `DurableBootstrapProvider` built from the source's own settings and
connection, with that subscriber's own progress; the SDK checks, as it opens
the provider, that the progress belongs to that subscriber. Nothing the source owns is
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

A persistent subscriber that stops and returns has a saved position. When the
source keeps a history it can read on the side, its paired provider can send
only the changes after that position instead of a new snapshot. This is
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
- It reads on a session or connection of its own, so the source's live
  stream and its other subscribers are not delayed. The database families
  read a temporary copy of the PostgreSQL slot, a second MySQL binary-log
  connection, the SQL Server change tables or the SQLite journal.

A source with a port view must be able to catch up every persistent subscriber
that returns behind it. The graph accepts a persistent subscriber's data edge
only when the source declares `rereads`
([Let a returning subscriber re-read the source's history](#let-a-returning-subscriber-re-read-the-sources-history)),
or offers catch-up and the subscriber reaches the paired provider through the
source's `bootstrap` input. Otherwise it refuses the edge with
`CatchUpUnavailable` when it binds: a subscriber that takes its starting state
any other way cannot be caught up, and neither can one of a source that
declares neither.

#### Test the provider with the conformance kit

The kit's suite for a provider that isn't paired,
`BootstrapConformance::new(&factory)`, describes and creates the provider as
the graph does, and runs its sessions for a subscriber and a served source of
its own. A paired kind runs `PairedBootstrapConformance` with its source's
factory instead, which also checks the coordinator and the handover
([Pair a provider with its source](#pair-a-provider-with-its-source)).
Stockroom's test writes a stock file with two products in two warehouses
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#snapshot-changes -->
```rust
/// The provider's declaration, refusals and sessions, and a snapshot for each
/// set of labels a subscriber can read.
#[tokio::test(flavor = "current_thread")]
async fn snapshot_passes_the_bootstrap_scenarios() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("inventory.json");
    let products = json!([
        {"sku": "bolts", "quantity": 3, "minimum": 5, "warehouse": "west"},
        {"sku": "nuts", "quantity": 40, "minimum": 10, "warehouse": "east"}
    ]);
    std::fs::write(&path, serde_json::to_vec(&products)?)?;
    let suite = BootstrapConformance::new(&WarehouseSnapshotFactory)?;
    let snapshot = json!({"path": path});
    let west = json!({"path": path, "warehouse": "west"});
    suite.declaration(&[snapshot.clone(), west.clone()])?;
    suite.refusals(&[(json!({"path": ""}), Some("path"))])?;
    // `source`, `stream` and `labels` come from the graph, never from configuration.
    suite.relation_keys(&snapshot)?;
    suite.session_requirements(&snapshot)?;
    let reads = |nodes: &[&str], records| -> anyhow::Result<SnapshotExpectation> {
        Ok(SnapshotExpectation {
            labels: Some(BootstrapLabels::new(
                nodes.iter().copied(),
                Vec::<String>::new(),
            )?),
            records,
        })
    };
    let everything = SnapshotExpectation {
        labels: None,
        records: 2,
    };
    suite
        .snapshot(
            snapshot.clone(),
            &[everything, reads(&["Product"], 2)?, reads(&["Order"], 0)?],
        )
        .await?;
    suite.snapshot(west, &[reads(&["Product"], 1)?]).await?;
    suite.dropped_stream(snapshot, 2).await?;
    // Both settings decide the starting state a subscriber gets.
    suite.changes(
        &json!({"path": "inventory.json"}),
        &[
            ("/path", json!("east.json"), FingerprintChange::State),
            ("/warehouse", json!("east"), FingerprintChange::State),
        ],
    );
    Ok(())
}
```

Each scenario checks one part of the provider's contract:

- `declaration` checks the factory's metadata and, for each configuration,
  the description and a created provider: the schema is valid, lowerCamelCase
  and fully described, the description agrees with the metadata, and the
  provider has the declared completion.
- `refusals` checks that `describe` and `create` both refuse each
  configuration, and that `describe` names the setting.
- `relation_keys` checks that the configuration may not hold `source`,
  `stream` or `labels`: the graph's relation supplies them.
- `session_requirements` checks that `create` refuses a request without the
  subscriber's scope and, for a provider in its served source's namespace, a
  session without a served source.
- `snapshot` runs one session for each `SnapshotExpectation`: the labels a
  subscriber reads, built with `BootstrapLabels::new` from node labels and
  relation labels, or `None` for everything the provider serves, and the
  number of records it gets. The records must be on the served stream,
  numbered from 1, in the served source's namespace, with only the labels the
  subscriber reads, and as many as expected. A quiescent provider, such as the
  warehouse snapshot, must return no watermarks. After the sessions, `stop`
  must succeed twice, and the stopped provider must serve the same snapshot
  again.
- `dropped_stream` drops a snapshot after its first record, as a subscriber
  that fails does, and checks that `stop` succeeds and that the provider then
  serves a whole snapshot.
- `changes` sets the JSON pointer of each case to its value and checks the
  class of the change, from the fingerprints the Host computes from the
  schema's change marks; it panics on the first mismatch.
  `bootstrap_fingerprints` returns the fingerprints themselves.

```sh
cargo test --locked --features plugins snapshot_passes
```

```text
test extensions::conformance::snapshot_passes_the_bootstrap_scenarios ... ok
```

The kit runs the provider without a graph. The starter's
`warehouse_snapshot_serves_a_late_subscriber` test of
[Give new subscribers the current stock](#give-new-subscribers-the-current-stock)
runs it in one. Some rules are left to your own tests:

- **What the kit can't see:** a `describe` that does no I/O, a snapshot that
  meets its deadline and stays within its size bounds without truncating, and
  a stop that times out but keeps its worker.
- **A durable or paired provider:** the handover intent recorded before it
  acts on the external system, a refused handover that doesn't match, catch-up
  replay and `ResetRequired`, and its cleanup retries.

The
[bootstrap provider standard's tests](../../../components/bootstrap-providers/STANDARD.md#tests)
list the rest.

#### Check the provider against its standard

The warehouse snapshot is a lesson; a production provider states each
setting's change class, refuses configuration keys the graph or its paired
source own, selects by the requested labels before it reads, and has tests for each
declaration. The
[bootstrap provider standard](../../../components/bootstrap-providers/STANDARD.md) is the
checklist a production provider meets: its declaration and what the graph
checks, configuration, sessions and labels, snapshots, durable providers,
pairing, catch-up, owned work and stop, errors, packaging and tests.

**Summary.** A bootstrap provider gives each new subscriber the starting state
it subscribes from, one session at a time. Its factory's metadata declares
what it needs from the graph (source progress, a pairing, independent reads),
its pure `describe` declares its completion, pairing and namespace, which the
graph checks when a definition is applied and when the edge binds, and
`create` builds one provider per session for the subscriber that asked. A
failed snapshot fails the subscriber's start. A quiescent provider streams
records and is exact only while writers are quiet; a durable provider records
its intent before it acts and reports the handover boundary its source resumes
from. A paired provider is opened by its source's coordinator from the
source's own settings, and can catch a returning subscriber up from the
source's history; a source with a port view must offer that catch-up or
re-read its history, or it refuses persistent subscribers. The conformance
kit checks the provider's declaration, refusals, sessions and snapshots, and
the change class of each of its settings.

<a id="24-write-services-and-providers"></a>

### 24. Write services and resource plugins

At the end of this chapter Stockroom runs a service of its own,
`stockroom.service/reorder-summary`, which reports how many reorders it has sent, and
reads a database password for Chapter 9's PostgreSQL source from its own
secret store, `stockroom.secret-store/secrets-file`. It also publishes an
identity provider, which supplies credentials, and links a state store, which
keeps the data that queries and delivery tracking use. You will test the
service, the secret store and the identity provider, and run all four.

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
Ready: running summary.yaml. Ctrl-C stops.
summary: Reorders sent so far: 0
reorder bolts: 3 on hand
summary: Reorders sent so far: 1
```

The service starts with the instance, and the count follows the notifier's
line within the service's two-second interval. A service has no output port,
so it reports through the `log` facade, and Stockroom prints each service's
messages after its Ready line, prefixed with the service's name; the listing
after `run` below shows how.

The factory declares the service's role and no ports
([summary.rs](stockroom/src/extensions/summary.rs)):

<!-- excerpt: stockroom/src/extensions/summary.rs#summary-factory -->
```rust
pub(crate) struct ReorderSummaryServiceFactory;

impl Factory for ReorderSummaryServiceFactory {
    /// A service has no data ports. It can take credentials from an
    /// identity provider, when its definition names one, so an instance may
    /// require `identity`.
    fn metadata(&self) -> FactoryMetadata {
        FactoryMetadata::service(REORDER_SUMMARY, &definition())
            .with_capabilities(Capabilities {
                services: HostServices {
                    credentials: true,
                    ..HostServices::default()
                },
                ..Capabilities::default()
            })
            .with_kind_capabilities(
                KindCapabilities::new().with_may_require(Claim::component(Capability::Identity)),
            )
    }

    fn configuration(&self) -> drasi_plugin_sdk::config::Schema {
        definition()
    }

    /// It keeps nothing and publishes nothing. With an identity bound, it
    /// requires `identity` of it.
    fn declare(
        &self,
        request: &DeclareRequest,
    ) -> anyhow::Result<drasi_plugin_sdk::contracts::InstanceDeclaration> {
        ReorderSummaryServiceConfig::parse(&request.request.configuration)?;
        let declaration = request.declaration();
        Ok(if request.bound("identity") {
            declaration.requiring(Claim::component(Capability::Identity))
        } else {
            declaration
        })
    }

    fn create(
        &self,
        request: &CreateRequest,
        _control: ControlSender,
        services: ServiceBindings,
    ) -> anyhow::Result<CreatedComponent> {
        let service = ReorderSummaryService {
            descriptor: self.metadata().descriptor(request.id.clone())?,
            configuration: ReorderSummaryServiceConfig::parse(&request.configuration)?,
            credentials: services.credentials,
            reported: None,
            running: false,
        };
        Ok(Component::Service(Box::new(service)).into())
    }
}
```

`FactoryMetadata::service(kind, &schema)` declares the service role and no
data ports. The rest is a factory like any other: a schema, published by `definition()`, with change marks (`path`
and `intervalMs` are both `runtime`), a pure `declare` that parses the
configuration, and a `create` that only builds the object. The names follow
the [service standard](../../../components/services/STANDARD.md#packaging):
`ReorderSummaryServiceFactory` builds a `ReorderSummaryService` from a
`ReorderSummaryServiceConfig`.

The summary keeps nothing and publishes nothing, so it claims nothing,
except when its definition names an identity provider. It then uses that
provider's credentials, so `declare` requires `identity` of it:
`request.bound("identity")` says whether the `identity` slot is bound, and
`requiring` adds the claim. The SDK refuses a declaration whose claims lie
outside the kind's lists, so the metadata lists the claim as one an instance
may require (`with_may_require`). The graph then checks that the bound
provider provides `identity`, as Stockroom's identity provider does
([Write an identity provider](#write-an-identity-provider)).

The service's work is `run`:

<!-- excerpt: stockroom/src/extensions/summary.rs#summary-run -->
```rust
#[async_trait]
impl PluginService for ReorderSummaryService {
    /// Runs until the graph stops it or reading the file fails; the graph
    /// drops this future at a pause or stop and calls `run` again when the
    /// service resumes or restarts.
    async fn run(&mut self) -> anyhow::Result<()> {
        if let (Some(service), None) = (&self.credentials, self.reported) {
            let request = CredentialRequest::new().with("hostname", "warehouse.internal");
            let (username, _token) = service.request(request).await?.try_into_auth_pair()?;
            drasi_plugin_sdk::log::info!("Reporting to warehouse.internal as {username}.");
        }
        loop {
            let count = self.count_reorders().await?;
            if self.reported != Some(count) {
                drasi_plugin_sdk::log::info!("Reorders sent so far: {count}");
                self.reported = Some(count);
            }
            tokio::time::sleep(Duration::from_millis(self.configuration.interval_ms)).await;
        }
    }
}

impl ReorderSummaryService {
    /// Counts the reorder lines in the file. A missing file holds none: the
    /// notifier has sent nothing yet. Any other failure to read it fails
    /// `run`; the I/O error stays in the chain and gives the failure its kind.
    async fn count_reorders(&self) -> anyhow::Result<usize> {
        let path = &self.configuration.path;
        match tokio::fs::read_to_string(path).await {
            Ok(text) => Ok(text
                .lines()
                .filter(|line| line.starts_with("reorder"))
                .count()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(anyhow::Error::new(error).context(format!("cannot read {path}"))),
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

`count_reorders` counts the reorder lines in the supplier's file. A missing
file means the notifier has sent nothing yet, so it holds no reorders. Any
other failure to read the file fails `run`, with the I/O error as its cause,
which gives the failure its kind: from a plugin, an I/O error is `transient`
unless it is a refused permission, invalid input or data, or an unsupported
operation ([failure kinds](../../../docs/reference/errors.md#failure-kinds)).
The summary reports with `drasi_plugin_sdk::log::info!`, from the `log` facade
the SDK re-exports, because the
[service standard](../../../components/services/STANDARD.md#observability)
forbids a service to write to stdout or stderr itself.

What a plugin's component logs while it works goes to that component's log
history in DrasiLib, not to the subscriber's output
([Set up logging](#set-up-logging)). Once Stockroom's definition runner has
printed its Ready line, it prints each service's history and then each
message that arrives ([connect.rs](stockroom/src/connect.rs)):

<!-- excerpt: stockroom/src/connect.rs#service-logs -->
```rust
/// Prints what each of `services` logs, as `<name>: <message>`. A service
/// has no output port, so its reports are log messages, and DrasiLib keeps
/// each component's messages for the application to read.
async fn print_service_logs(
    core: &DrasiLib,
    services: &[String],
) -> anyhow::Result<tokio::task::JoinSet<()>> {
    let mut printers = tokio::task::JoinSet::new();
    for name in services {
        let service = ComponentName::try_new(name.as_str())?;
        let (history, mut live) = core
            .subscribe_component_logs_by_name(ComponentRole::Service, &service)
            .await?;
        let name = name.clone();
        printers.spawn(async move {
            for message in history {
                println!("{name}: {}", message.message);
            }
            loop {
                match live.recv().await {
                    Ok(message) => println!("{name}: {}", message.message),
                    // Behind by more than the channel holds: go on from the oldest kept.
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }
    Ok(printers)
}
```

The history keeps only what passes the log runtime's filter. Stockroom's
runtime keeps information messages and above unless `RUST_LOG` sets another
filter, so the reports disappear if you run the lesson with `RUST_LOG=warn`. Dropping the `JoinSet`
when the run ends aborts the printers.

**Try it.** While the lesson runs, replace the supplier's file with a
directory:

```sh
rm -f reorders.txt && mkdir reorders.txt
```

Within two seconds Stockroom stops:

```text
Stockroom: component 'summary' failed: error 3: cannot read reorders.txt: Is a directory (os error 21)
```

The file exists but can't be read, so `run` fails instead of counting it as
empty. Stockroom stops on any failed component
([Start with state, then inspect history](#start-with-state-then-inspect-history)),
and the failure is transient, so it can be retried once the file is readable.
Remove the directory afterwards with `rmdir reorders.txt`.

**Try it.** Add `intervalMs: 50` under the service's `config` and run the
lesson. Stockroom exits before it starts anything:

```text
Stockroom: invalid graph definition: services.summary.config.intervalMs: intervalMs: configuration field intervalMs is below its minimum
```

The schema's `minimum(100)` is checked when the definition is compiled. Remove
the line afterwards.

The kit's suite for a service, `ServiceConformance::new(&factory, id)`, builds
the service as a Host does and drives it as the graph does: `run` runs from a
Start or Resume until it returns, or for the kit's settle time of 300
milliseconds, and is then dropped, as the graph drops it at a Pause or Stop.
The suite's Host, a `TestHost`, binds each Host service the factory declares.
The summary declares credentials, which a Host binds only for a definition
that names an identity, so the test runs `lifecycle` once with them and once
with `TestHost::default().without(OptionalService::Credentials)`.

For a test that drives the hooks itself, `testing::create_request` builds the
request a host sends, and `testing::contexts` gives each hook a context with a
fresh operation scope and a ten-second deadline. `KindDeclarations` declares
instances of the factory as the SDK does, checking each declaration against
the kind's lists, and `claim_sets` returns a declaration's provided and
required claims ([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#summary-lifecycle -->
```rust
/// The summary through its hooks and `run`, as the graph drives it. It has
/// nothing to initialize and no management, so
/// `dispose_after_failed_initialize` and `apply` don't apply.
#[tokio::test(flavor = "current_thread")]
async fn summary_passes_the_service_scenarios() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    // No reorders file yet: the notifier has sent nothing, so the count is 0.
    let path = directory.path().join("reorders.txt");
    let summary = json!({"path": path, "intervalMs": 100});
    // The kit binds the credentials the factory declares, as a Host does for
    // a definition that names an identity, so `run` reports as the kit's user.
    let suite = ServiceConformance::new(&ReorderSummaryServiceFactory, SUMMARY)?;
    suite.lifecycle(summary.clone()).await?;
    // Without an identity in the definition, the Host binds no credentials.
    ServiceConformance::new(&ReorderSummaryServiceFactory, SUMMARY)?
        .with_host(TestHost::default().without(OptionalService::Credentials))
        .lifecycle(summary.clone())
        .await?;
    suite.cancelled_start(summary.clone()).await?;
    suite.dispose_matrix(summary.clone()).await?;
    suite.erase(summary.clone()).await?;
    suite.configuration_round_trip(&[summary.clone(), json!({"path": "orders.txt"})])?;
    // Both settings only rebuild the summary: it keeps no state.
    suite.change_matrix(
        &summary,
        &[
            (
                json!({"path": "orders.txt", "intervalMs": 100}),
                Some(FingerprintChange::Runtime),
            ),
            (
                json!({"path": path, "intervalMs": 500}),
                Some(FingerprintChange::Runtime),
            ),
            (json!({"path": ""}), None),
        ],
    )
}

/// Builds the summary for `path` and starts it, as the graph does, with the
/// kit's request and contexts, for a test of the summary's own behavior.
async fn start_summary(path: &std::path::Path) -> anyhow::Result<Box<dyn PluginService>> {
    let id = ComponentId::try_new(SUMMARY)?;
    let configuration = json!({"path": path, "intervalMs": 100});
    let request = create_request(&ReorderSummaryServiceFactory, &id, configuration);
    let created = ReorderSummaryServiceFactory.create(
        &request,
        ControlSender::default(),
        ServiceBindings::none(),
    )?;
    let Component::Service(mut summary) = created.component else {
        anyhow::bail!("the factory did not create a service");
    };
    summary.initialize(&contexts::initialize()).await?;
    summary.start(&mut contexts::start()).await?;
    Ok(summary)
}

/// A path that exists but can't be read fails `run` instead of counting as
/// no reorders. The I/O error makes the failure transient: a retry can
/// succeed once the file is readable.
#[tokio::test(flavor = "current_thread")]
async fn summary_fails_when_its_file_cannot_be_read() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    // A directory at the path: reading it fails, and not because it is missing.
    let mut summary = start_summary(directory.path()).await?;
    let Err(error) = tokio::time::timeout(Duration::from_secs(1), summary.run()).await? else {
        anyhow::bail!("run ended without an error");
    };
    anyhow::ensure!(
        failure_kind(&error) == Some(FailureKind::Transient),
        "not transient: {error:#}"
    );
    summary.stop(&contexts::stop(StopMode::Drain)).await?;
    Ok(())
}

/// With an identity bound, the summary requires `identity`, so the graph
/// checks that the provider supplies credentials; without one, it requires
/// nothing. `declare` panics if a claim is outside the kind's lists.
#[test]
fn summary_requires_identity_only_when_one_is_bound() {
    let declarations = KindDeclarations::new(&ReorderSummaryServiceFactory);
    let summary = json!({"path": "reorders.txt"});
    assert_eq!(
        claim_sets(&declarations.declare(summary.clone(), &[])),
        Default::default()
    );
    let identity = Claim::component(Capability::Identity);
    assert_eq!(
        claim_sets(&declarations.declare(summary, &[("identity", false)])),
        (Default::default(), [identity].into())
    );
}
```

- `lifecycle` checks a stop before start, start, a refused second start,
  `run`, a Pause after `run` is dropped, Resume and `run` again, a Drain stop,
  a restart and `run`, an Abort stop and disposal. `run` must not fail: the
  file is missing, so the summary counts no reorders and keeps running.
- `cancelled_start` starts the summary with a Start that is already
  cancelled. A service whose start awaits nothing may succeed, as the
  summary's does; after a Stop it must start and run.
- `dispose_matrix`, `erase`, `configuration_round_trip` and `change_matrix`
  check what they check for the feed. Both of the summary's settings are
  runtime settings: it keeps no state.

The summary's own tests check the rest of what the graph relies on: a file
that exists but can't be read fails `run` with a transient failure, and the
summary requires `identity` exactly when an identity provider is bound.

```sh
cargo test --locked --features plugins summary
```

```text
test extensions::conformance::summary_requires_identity_only_when_one_is_bound ... ok
test extensions::conformance::summary_fails_when_its_file_cannot_be_read ... ok
test extensions::conformance::summary_passes_the_service_scenarios ... ok
```

The tests run in parallel, so their lines can come in another order.

Some rules of a service are left to your own tests:

- **What `run` keeps.** The kit drops `run` and runs it again, but it can't
  tell whether anything was lost. The summary keeps the count it last
  reported in the object, so a resumed `run` reports only a change.
- **What the kit can't see:** a `run` that never blocks a thread, work it
  spawns registered and joined, and credentials that are never stored. The
  Host SDK has no loaded target for a service, so a service's built library
  isn't checked.

The [service standard's tests](../../../components/services/STANDARD.md#tests)
list the rest.

<a id="know-what-a-provider-is"></a>

#### Know the resource roles

A **resource plugin** supplies a state store, secret store or identity
provider rather than a graph component. It has no data ports or component
lifecycle hooks. The host constructs and owns it; secret stores and identity
providers also have `open` and `close` hooks around requests.

| Resource role | Factory trait | Resource trait | What components get from it |
|---|---|---|---|
| `secretStore` | `SecretStoreFactory` | `SecretStore::get_secret(name)` returns a `SecretValue` | The values of `${secret:…}` and `${secret-json:…}` references in their configuration |
| `identityProvider` | `IdentityProviderFactory` | `IdentityProvider::get_credentials(&CredentialRequest)` returns `Credentials` | Credentials at start, or on request ([Supply credentials to a component](#supply-credentials-to-a-component)) |
| `stateStore` | `StateStoreFactory` (the SDK's `state-stores` feature) | `drasi_core::graph::StateStore` | The stores that keep their indexes, results and delivery progress |

Each factory publishes a `ProviderFactoryMetadata`: its kind, its resource role,
its configuration version and schema, and its kind's capability lists, which
`ProviderFactoryMetadata::new` fills with the role's: every secret store
provides `secrets`, every identity provider `identity`, and every state store
the two storage services. `with_kind_capabilities` replaces them to add what
an instance may provide or require, and the SDK refuses lists whose
`provides` differ from the role's. A factory's `validate` is pure and its `create` builds the resource from its
configuration alone; readiness I/O for a secret store or identity provider belongs in `open` and
cleanup in its `close`. A failed request is a `ProviderError` with a reason,
`notFound`, `denied`, `invalid` or `unavailable`; only `unavailable` is
retried, and the message never contains secret material. The Host runs a
secret store's or identity provider's requests concurrently up to its
factory's `max_concurrency()`: 16 unless the metadata sets another limit with
`with_max_concurrency(n)`, at most 64. It refuses more as busy, and bounds
each one by a deadline. A state store declares no limit, and the SDK refuses
one that does; the [provider limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits) give both.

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
        // The role's kind lists come with it: every secret store provides `secrets`.
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(SECRETS_FILE),
            ResourceRole::SecretStore,
            1,
            &schema,
        )
    }

    fn validate(&self, request: &ProviderCreateRequest) -> anyhow::Result<()> {
        path(request).map(|_| ())
    }

    fn create(&self, request: &ProviderCreateRequest) -> anyhow::Result<Arc<dyn SecretStore>> {
        Ok(Arc::new(SecretsFile {
            path: path(request)?,
            read_timeout: READ_TIMEOUT,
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
resource role, the configuration version and the schema, and declares the
role's kind lists: every secret store provides `secrets`, which the graph
requires of a store that resolves references. `path` is marked `runtime`: the store keeps
nothing of its own, so a new file only builds it again. `validate` refuses an
empty path with the same `ConfigurationRefusal` a component factory uses.

The store itself:

<!-- excerpt: stockroom/src/extensions/secrets.rs#secrets-store -->
```rust
/// How long one read of the file may take: well inside the Host's 30-second
/// request deadline, so a stalled file system fails with this store's own
/// message.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

struct SecretsFile {
    path: String,
    /// `READ_TIMEOUT`, or a shorter bound in a test.
    read_timeout: Duration,
}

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
    /// Reads the whole file within `read_timeout`. It changes nothing, so a
    /// request dropped at the Host's deadline leaves the store as it was.
    async fn read(&self) -> Result<std::string::String, ProviderError> {
        tokio::time::timeout(self.read_timeout, tokio::fs::read_to_string(&self.path))
            .await
            .map_err(|_| {
                ProviderError::unavailable(format!(
                    "reading {} took longer than {} ms",
                    self.path,
                    self.read_timeout.as_millis()
                ))
            })?
            .map_err(|error| {
                // Retryable: the file may appear or become readable.
                ProviderError::unavailable(format!("cannot read {}: {}", self.path, error.kind()))
            })
    }
}
```

`open` runs once, before any request, and fails the store's construction when
the file cannot be read; the SDK refuses a request until `open` has
succeeded. `get_secret` reads the file again on every request:
the host caches nothing, so a value changed in the file is used the next time
a component is built, with no rebuild of the store. `drasi.secret-store/file`
reads its JSON file the same way
([its README](../../../components/secret_stores/file/README.md)). Caching is
a store's choice, and its `README.md` says which it makes. A store that reads
at every request bounds each read well inside the Host's 30-second request
deadline and keeps it cancel-safe, as the
[secret store standard](../../../components/secret_stores/STANDARD.md)
requires. `READ_TIMEOUT` fails a read that takes longer than 10 seconds
`unavailable`, with the store's own message. `read` changes nothing, so a
request dropped at the deadline leaves the store as it was. The
`a_stalled_read_fails_within_its_bound` test in secrets.rs checks both with
a named pipe that no one writes. A `SecretValue` never prints its value; it and the
secret's name have [size limits](../../../docs/reference/plugin-interface.md#service-and-provider-limits).
There is no call that lists secrets. A secret store's own configuration may
use only environment references (`${env:NAME}`), so a store never depends on
another store.

The conformance kit drives a secret store through the same interface a loaded
library uses. `secret_store_conformance` takes the plugin's definition, the
store's kind, its configuration and the secrets to ask for, each with its
expected value or `None` for a missing one
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#secret-store-conformance -->
```rust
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
```

It checks that the configuration's keys are lowerCamelCase and that a second
`open` is refused. Each listed secret must resolve to its value, never shown
in `Debug`, or fail `notFound`, not retryable, and no failure may contain a
secret's value. An oversized or invalid name must be refused, a request
beyond the factory's declared concurrency must fail `BUSY`, and after `close`
every request fails `CLOSED`:

```sh
cargo test --locked --features plugins secret_store_conformance
```

```text
test extensions::conformance::secrets_file_passes_secret_store_conformance ... ok
```

The store is published with `with_providers` in the plugin definition of
[Register and load the plugin](#register-and-load-the-plugin). A definition names a secret store,
identity provider or state store kind only when the builder has a provider
registry that holds it ([connect.rs](stockroom/src/connect.rs)):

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

`PluginRegistry::register_plugin` registers a plugin's secret store, identity
provider and state store factories beside its component factories. The builder of Chapter 9 passes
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
store, so the reference needs no store name. A definition with several stores
names one, as in `${secret:stockroom-secrets/inventory-password}`, and refuses
a reference without a store name as ambiguous. The PostgreSQL plugins mark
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
   again. The snapshot provider cannot resolve its `password` reference, so it
   fails and Stockroom stops. The error names the store and the secret but no
   value:

   ```text
   Stockroom: component 'inventory-snapshot' failed: secret store secret-store/stockroom-secrets could not resolve inventory-password: notFound
   ```

   The source's `password` names the same secret. With a wrong password
   instead, the database refuses the login, and the error is PostgreSQL's
   `password authentication failed for user "postgres"`.

5. Restore the secret's name, set the store's `path` in `secrets.yaml` to
   `""` and run it again. Stockroom refuses the definition before it starts
   anything. A store's `validate`, like a component's `declare`, is checked
   when the definition is compiled, and its refusal is placed at the setting
   it names:

   ```text
   Stockroom: invalid graph definition: secretStores.stockroom-secrets.config.path: path must not be empty [R7]
   ```

   Restore the path.

When you have finished, remove the container with
`podman stop stockroom-postgres`. The starter's `.gitignore` keeps
`secrets.env` out of version control.

#### Write an identity provider

An identity provider answers credential requests. A request is a
`CredentialRequest`, a [bounded](../../../docs/reference/plugin-interface.md#service-and-provider-limits)
set of string properties. `drasi_plugin_sdk::credential_property` names the
documented keys, `port`, `scope`, `resource` and `username`, and other keys
pass through: the Host sends the destination's `hostname` and `port` when it
resolves a component's activation credentials, and Stockroom's service sends
`hostname`. The `context` map of the definition's `identityProviders` entry
holds properties the operator fixes, which override what the component sends
([graph definition](../../../docs/reference/graph-definition.md)). Validate
the destination before returning its credential. Stockroom's plugin publishes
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
        // Every identity provider provides `identity`, which `new` declares.
        ProviderFactoryMetadata::new(
            drasi_plugin_sdk::implementation(WAREHOUSE_IDENTITY),
            ResourceRole::IdentityProvider,
            1,
            &Schema::new([token.secret()]),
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
a certificate and key; `Debug` never shows any of them. `new` declares that
every identity provider provides `identity`. The host caches nothing,
so every request reaches the provider: a provider that issues expiring tokens
owns their cache and their renewal. `open` and `close` are optional, as for a
secret store. [Resolve credentials and secrets explicitly](#resolve-credentials-and-secrets-explicitly)
constructs this provider as a host instance whose token comes from a secret
store.

`identity_conformance` drives an identity provider through the same interface,
for one request, and returns the credentials it got
([conformance.rs](stockroom/src/extensions/conformance.rs)):

<!-- excerpt: stockroom/src/extensions/conformance.rs#identity-conformance -->
```rust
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

It checks that the configuration's keys are lowerCamelCase, that the
credentials are valid and their secret parts never appear in their `Debug`
output, that a request with too many properties is refused, that a request
beyond the factory's declared concurrency fails `BUSY`, and that after
`close` every request fails `CLOSED`. Unlike the secret store suite, it asks
for one request only, so test the destinations and names a provider must
refuse with requests of your own:

```sh
cargo test --locked --features plugins identity_conformance
```

```text
test extensions::conformance::warehouse_identity_passes_identity_conformance ... ok
```

**Try it.** Change the hostname in the test's request to another host and run
it again: the test fails with
`Error: error 3: unexpected credential destination`, the provider's refusal.
Restore it.

A component takes credentials from an identity provider through the
`credentials` host service. The summary service's factory declares it in
`Capabilities::services` (`HostServices { credentials: true, .. }`), and
`create` keeps `ServiceBindings::credentials`, which holds a
`CredentialService` when the service's definition names an identity and
nothing otherwise. With an identity named, the summary's declaration requires
`identity`, so the graph checks that the provider provides it, as every
provider of Stockroom's kind does. At its first `run` the service asks
for credentials for `warehouse.internal`, the code shown in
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
Ready: running identity.yaml. Ctrl-C stops.
summary: Reporting to warehouse.internal as stockroom.
summary: Reorders sent so far: 0
```

The service received the provider's credentials, built from a token that only
the secret store holds; nothing printed the token. `summary.yaml`, without an
identity, prints no `Reporting` line.

#### Write a state store

The stores a definition declares under `stateStores` keep the indexes,
results and retained output of queries and stateful continuous models, the
journals of `qos` and `retained` pipes, and values kept by key: a component's
own state, source and input progress, and the delivery progress of delivery
reactions. State stores are linked
into the host, never loaded from a library: the factory trait needs the SDK's
`state-stores` feature, which links `drasi-core`, and the library export refuses
it. Because the host constructs the factory, it can hold host objects, such as
a memory budget shared by every store it creates.

A factory publishes the same metadata as the other resource plugins, and adds a pure
`durability` that says which failures the committed data of a store of a given
configuration survives.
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
            "The store's directory, relative to the host's storage directory; `..` is refused.",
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

    /// Pure: the rules the schema cannot express.
    fn validate(&self, request: &StateStoreRequest) -> anyhow::Result<()> {
        path(&request.request.configuration).map(|_| ())
    }

    /// A store's committed data survives a process restart, so it provides
    /// `persistence`.
    fn durability(&self, configuration: &serde_json::Value) -> anyhow::Result<StorageDurability> {
        path(configuration)?;
        Ok(StorageDurability::LOCAL_PROCESS_RESTART)
    }

    async fn create(&self, request: &StateStoreRequest) -> anyhow::Result<Arc<dyn StateStore>> {
        let path = path(&request.request.configuration)?;
        // With a storage directory, every store stays inside it. A temporary
        // store, whose directory DrasiLib fills, gets none.
        let directory = match &request.storage_root {
            Some(root) => {
                ConfigurationRefusal::ensure(
                    path.is_relative(),
                    "path",
                    "path must be relative to the host's storage directory",
                )?;
                root.join(path)
            }
            None => path.to_path_buf(),
        };
        Ok(Arc::new(RocksDbGraphStateStore::new(
            directory,
            RocksIndexOptions::new(false, false, self.budget.clone()),
        )))
    }
}

/// The store's directory: not empty, and never outside its parent.
fn path(configuration: &serde_json::Value) -> anyhow::Result<&Path> {
    let path = Path::new(configuration["path"].as_str().unwrap_or_default());
    ConfigurationRefusal::ensure(
        !path.as_os_str().is_empty(),
        "path",
        "path must not be empty",
    )?;
    ConfigurationRefusal::ensure(
        !path.components().any(|part| part == Component::ParentDir),
        "path",
        "path must not contain `..`",
    )?;
    Ok(path)
}

pub(crate) fn ledger_plugin(budget: RocksDbMemoryBudget) -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new_with_providers(
        "stockroom-state-stores",
        "0.1.0",
        vec![ProviderFactory::StateStore(Arc::new(LedgerStateStoreFactory { budget }))],
    )
}
```

`durability` is asked when a definition is checked, before the store exists,
so it builds, opens and connects nothing. What the store provides follows
from it. `KindCapabilities::state_store()` declares `indexedState` and
`keyValueState`, the indexed and key-value services every state store
provides, and lists `persistence` in `may_provide`. The SDK's `declare`, a
method of `dyn StateStoreFactory` that a factory cannot replace, returns
`state_store_claims(durability)`: the two storage services, and `persistence`
exactly when committed data survives a process restart
(`StorageDurability::LOCAL_PROCESS_RESTART`), so a store can claim neither
more nor less than its durability. Components that keep state across a restart require it of their store. A
component never names the storage services: the Host requires `indexedState`
of a component's `processing` slot and `keyValueState` of its other slots on
its behalf, as [Declare host services](#declare-host-services) explains.

A definition can mark a store `temporary: true`. DrasiLib then gives it a new,
empty subdirectory of the instance's temporary directory
(`DrasiLibBuilder::with_temporary_directory`), fills the setting the schema
marks with `location()` with it, and removes it at shutdown
([graph definition](../../../docs/reference/graph-definition.md)). A
temporary store keeps both storage services but never provides
`persistence`. It needs the instance's temporary directory, so a kind whose
schema marks a location adds `temporaryStorage` to `may_require`, as the
ledger does.

`validate` is pure, like `declare`, and refuses what the schema cannot
express with a `ConfigurationRefusal` naming the setting. The ledger refuses
an empty `path` and one with a `..` component. `create` receives the host's
storage directory for the store, when it has one, in `storage_root`: the
ledger resolves a relative `path` against it and refuses an absolute one, and
uses the path as given when there is none, as for a temporary store.

The ledger reaches its data with no credential. A store that needs one takes
each credential as its own top-level `Field::secret()` field, never part of
its location or server address, and refuses a credential written into the
location, at the location's setting: a secret never enters a fingerprint, so
a location inside one would hide a change of where the data is. Mark each
credential `runtime`, because it changes how the store reaches its data, not
which data it is. Garnet's `username` and `password` are the example
([its configuration](../../../components/state-stores/garnet/CONFIGURATION.md)).
The marks decide what a changed `stateStores` entry does to the components
that use the store
([Choose removal semantics](#choose-removal-semantics)): mark `state` exactly
the settings that decide which data the store holds.

The [capability reference](../../../docs/reference/capabilities.md) explains
the other storage slots and the refusals you see when a requirement is missing.

The store itself implements `drasi_core::graph::StateStore`:

| Method | Contract |
|---|---|
| `create_indexes(graph_id, component_id)` | Builds one owner's isolated `IndexBundle` in that scope; the owner uses it exclusively |
| `durability()` | Which failures committed data survives. It must agree with the factory's `durability` for the store's configuration, from which its claims follow |
| `inventory()` | Lists the owners the store holds data for, as `StorageOwner`s (the graph scope and the component ID), plus any partition whose owner it cannot tell; `StoreInventory::Unlisted` when it cannot list them |
| `erase_owner(owner)` | Erases everything one owner holds. Idempotent: an absent owner is already erased. Refuses an owner whose data is open in this process |

An `IndexBundle` is everything one owner keeps in one transaction domain: an
`IndexSet` of element, archive, result and future indexes with the session
control that commits them, and optional checkpoint, outbox and live-results
resources. Every use of a store goes through a bundle. A query's indexed
processing opens one, a component's key-value state opens one in a scope of
its own, and so do the journals of `qos` and `retained` pipes and DrasiLib's
own records, so an owner is not always a component. A store that is not a
wrapper around the RocksDB one therefore implements each part: the
`drasi_core::interface` traits `ElementIndex`, `ElementArchiveIndex`,
`ResultIndex`, `FutureQueue`, `SessionControl`, `CheckpointStore`,
`OutboxWriter` and `LiveResultsWriter` state their contracts. It builds each
bundle over one session, so that its resources commit together, and gives
the bundle a `BundleCleanup` with `with_cleanup`: the owner of work that can
outlive a cancelled await, such as a blocking task or a command already sent
to a server. Wrapping each resource in a `ScopedIndex` over one
`BlockingScope` provides one. Durable pipes, shared storage, time merge,
durable middleware and delivery progress refuse a bundle without a cleanup
owner. The [bundles](../../../components/state-stores/STANDARD.md#bundles)
section of the state store standard gives the rules, which the RocksDB store
follows; the ledger and the sketch below inherit its cleanup.

`create_indexes` and `durability` are required. `inventory` defaults to
`StoreInventory::Unlisted` and `erase_owner` refuses with
`IndexError::NotSupported`, so a store that keeps data across a restart
implements both. `transaction_group` and `state_store_dependency` are only for
a store that shares one session or wraps another store.

A store reports failures as `IndexError`. A failure to reach the backend is
`ConnectionFailed` or `IoError`, which the graph retries; undecodable data is
`CorruptedData` and an unsupported operation `NotSupported`, which are
terminal. Classify a backend client's errors in one function that every call
site uses, so that a new call site cannot report an I/O, connection or timeout
failure as permanent; Garnet's
[failure.rs](../../../components/state-stores/garnet/src/failure.rs) is the
example. No message carries a credential, and the store never logs a failure
it returns: the graph reports it.

DrasiLib uses `inventory` and `erase_owner` to prune data that no component owns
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
state store also validates and hashes the scope and owner names it turns into
paths, as `drasi.state-store/rocksdb` does
([provider.rs](../../../components/state-stores/rocksdb/src/provider.rs),
[owners.rs](../../../components/state-stores/rocksdb/src/owners.rs)). The
RocksDB and Garnet stores name each owner's partition with
`StorageScope::component_key`, so that no two owners share one, and their
`inventory` reads the scope and owner back with
`drasi_state_store_common::storage_keys::owner_of`, which returns `None` for a
name that encoding did not produce.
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

The kit's suite for a state store, `StateStoreConformance::new(&factory,
root)`, needs the SDK's `state-stores` feature beside `test-support`. It keeps
every store it builds under `root`, a directory the test owns, and builds each
from a request scoped to instance `conformance-instance`, graph
`conformance-graph` and resource `conformance-store`, calling `validate`
before every `create`. A state store binds no Host services, so the suite
takes no `TestHost` ([ledger.rs](stockroom/src/ledger.rs)):

<!-- excerpt: stockroom/src/ledger.rs#ledger-conformance -->
```rust
/// The ledger's declaration, refusals and location rules, and its
/// stores' bundles, reopening and inventory, under a root the test owns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ledger_passes_the_state_store_scenarios() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let factory = LedgerStateStoreFactory {
        budget: RocksDbMemoryBudget::default(),
    };
    let suite = StateStoreConformance::new(&factory, root.path());
    let ledger = json!({"path": "ledger"});
    suite
        .declaration(&[StateStoreCase {
            configuration: ledger.clone(),
            durability: StorageDurability::LOCAL_PROCESS_RESTART,
        }])
        .await?;
    suite.refusals(&[(json!({"path": ""}), "path"), (json!({"path": "../ledger"}), "path")])?;
    suite.location_rules(&ledger).await?;
    suite.temporary(&ledger).await?;
    suite.bundles(&ledger).await?;
    suite.reopen(&ledger).await?;
    suite.inventory(&ledger).await
}
```

- `declaration` checks the kind's role and lists and, for each
  `StateStoreCase`, that `durability` is the case's and the built store's, and
  that `declare` gives that durability's claims. It opens nothing.
- `refusals` checks that `validate` or `durability` refuses each
  configuration and names the setting: here an empty `path` and one that
  leaves the storage root.
- `location_rules` checks the setting the schema marks with `location()`: a
  relative path resolves under the storage root and a missing directory is
  created, an absolute one is refused when there is a root and accepted when
  there is none, and a `..` component is refused in either case.
- `temporary` builds a temporary store, whose location DrasiLib fills and
  which has no storage root, and opens it.
- `bundles` checks one owner's bundle: it carries the store's durability and
  a cleanup owner, its outputs commit together when the store provides
  `persistence`, two owners, and one owner in two graphs, never see each
  other's data, and a cancelled bundle refuses new work.
- `reopen` checks that a store built again from the same configuration and
  root reads what the first one committed.
- `inventory` checks that `inventory` lists the owners of two graphs, and that
  `erase_owner` is refused while an owner's bundle is open, then removes
  exactly that owner, and succeeds again when nothing is left.

```sh
cargo test --locked --features plugins,persistence ledger_passes
```

```text
test ledger::tests::ledger_passes_the_state_store_scenarios ... ok
```

The kit can't see how a store does its work. Test yourself that:

- blocking I/O runs on the blocking pool inside the bundle's scope, never on
  the async executor;
- the store refuses data written in a storage format it doesn't know;
- `transaction_group` and `state_store_dependency` keep their defaults,
  unless the store shares a session or wraps another;
- no refusal, error or log record carries a credential, and a backend's
  authentication failure is permanent;
- the backend's errors are classified: every I/O, connection and timeout
  failure is `ConnectionFailed`, every permanent one stays permanent, and a
  bundle built again after a dropped connection recovers;
- the store never logs a failure it returns.

The ledger inherits the RocksDB store's indexes, whose own tests cover these.
The
[state store standard's tests](../../../components/state-stores/STANDARD.md#tests)
list what else a store's tests cover.

#### Check services and resource plugins against their standards

Each kind has its checklist:

- the [service standard](../../../components/services/STANDARD.md): declaring
  the kind, `run` and owned workers, configuration, changes and management,
  owned state, errors, observability and tests;
- the [secret store standard](../../../components/secret_stores/STANDARD.md):
  lifecycle, declaration, configuration, resolving secrets, what is never
  logged or stored, errors and tests;
- the [identity provider standard](../../../components/identity-providers/STANDARD.md):
  lifecycle, declaration, configuration, requests, credentials, what is never
  logged or stored, errors and tests;
- the [state store standard](../../../components/state-stores/STANDARD.md):
  declaration, lifecycle, configuration, bundles and their cleanup, inventory
  and erasure, errors and tests.

**Summary.** A service is a component with no data ports whose work is `run`;
the graph drops `run` at a pause or stop and runs it again afterwards, so the
service keeps what matters in its object. It reports through the `log`
facade, and the application reads its messages from DrasiLib's log history
for the component; a service that uses a bound identity requires `identity`. Resource plugins supply resources,
not components: a secret store resolves `${secret:…}` references, an identity
provider answers credential requests, and a state store keeps the data
components use. Each publishes its kind, role, schema and capability lists and
builds from configuration alone. A secret store or identity provider does its
I/O in `open`, and the conformance kit drives it through the interface a
loaded library uses; the kit drives a service through its hooks and `run`,
and a state store through its bundles, reopening and inventory. A state store
opens one owner's data when it creates that owner's index bundle, over one
session and with a cleanup owner, keeps every store inside the host's storage
directory, declares `persistence` exactly when
its data survives a restart, and lists and erases the owners it holds data
for, so DrasiLib can prune what no component owns.

### 25. Test, package, sign and publish a plugin

At the end of this chapter Stockroom loads its own plugin from a library
built from the starter's `plugin/` crate. You will know what the plugin SDK's
conformance kit checks for each role and what it leaves to your own tests,
and how a plugin becomes a library that a host can trust: built as a release
artefact, published to an OCI registry with a cosign signature, and verified
by the host before it is loaded.

#### Test a plugin with the conformance kit

Chapters 20 to 24 test each of Stockroom's kinds with the plugin SDK's
conformance kit as you write it. The kit, `drasi_plugin_sdk::testing` with
the SDK's `test-support` feature, has a suite for every role:

| Role | Suite | Stockroom's test |
|---|---|---|
| Source | `SourceConformance` | [The feed](#test-the-feed-with-the-conformance-kit) |
| Reaction | `ReactionConformance` | [The notifier](#test-the-notifier-with-the-conformance-kit) |
| Continuous model | `ContinuousModelConformance` | [The reorder-priority models](#test-the-models-with-the-conformance-kit) |
| Bootstrap provider | `BootstrapConformance`, or `PairedBootstrapConformance` for a paired kind | [The warehouse snapshot](#test-the-provider-with-the-conformance-kit) |
| Service | `ServiceConformance` | [The reorder summary](#run-a-service-beside-the-graph) |
| Secret store | `secret_store_conformance` | [The secrets file](#write-a-secret-store) |
| Identity provider | `identity_conformance` | [The warehouse identity](#write-an-identity-provider) |
| State store | `StateStoreConformance`, with the SDK's `state-stores` feature too | [The ledger](#write-a-state-store) |

The source, reaction, continuous model and service suites build each object
through its factory as a Host does: in a graph scope of the kit's own, with
the Host services the factory declares bound to test doubles, and with the
checks the SDK makes at construction, so a component whose handlers disagree
with its declaration fails there. The doubles are a `TestHost`. By default it
binds every service the factory declares; `with_host` gives a suite another
one. `TestHost::default().without(OptionalService::Credentials)` leaves on-demand
credentials unbound, as a Host does for a definition that names no identity;
the other `OptionalService` variants are admission, component state,
activation credentials and bootstrap coordination. `with_credentials` sets
the credentials the doubles hand out, and `with_progress` binds a source
progress view the test keeps.

These four suites share their disposal and configuration scenarios.
`dispose_matrix` builds the component once for each of the six disposals in
`DISPOSE_MATRIX`: a shutdown, a removal that keeps state and one that erases
it, a replacement that keeps state and one that erases it, and the disposal
after a failed initialization. `erase`, `dispose_after_failed_initialize`,
`configuration_round_trip`, `change_matrix` and `apply` follow, where they
apply to the component. The
[plugin interface reference](../../../docs/reference/plugin-interface.md#test-a-plugin)
describes the doubles, `DISPOSE_MATRIX`, linked and loaded runs, and the kit
for each role. Each role's standard lists its suite's scenarios and the rules
no kit checks, which your own tests cover; Chapters 20 to 24 teach the ones
that matter for Stockroom's kinds.

Run every one of Stockroom's kit tests:

```sh
cargo test --locked --features plugins conformance
```

```text
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 34 filtered out; finished in 2.13s
```

The count of filtered tests and the time vary. The ledger's suite needs the
`persistence` feature as well: run it with
`cargo test --locked --features plugins,persistence ledger_passes`. Run the
suites on both Tokio runtime flavors, as Stockroom's notifier tests do.

To test the built library through the C ABI, enable the Host SDK's
`test-support` feature, load the factory with
`drasi_host_sdk::plugins::conformance::LoadedTarget::load(path, "<kind>")`,
and pass the target to `SourceConformance::with_target` or
`ReactionConformance::with_target`; only these two suites take a loaded
target. A loaded run differs from a linked one in two ways. A loaded library
acknowledges a repeated, completed transition, such as a second start,
instead of refusing it, so that a host can retry after a lost reply; the kit
checks that the component still works afterwards. And a loaded target binds
no Host service. `apply` and `batching` need the linked factory.

The kit never runs a graph. Test the external system, security boundaries
and every recovery claim separately, with the graph running, as Stockroom's
lesson tests do. Each role's standard lists the scenarios to run and what
else its tests cover
([source](../../../components/sources/STANDARD.md#tests),
[reaction](../../../components/reactions/STANDARD.md#tests),
[continuous model](../../../components/continuous-models/STANDARD.md#tests),
[bootstrap provider](../../../components/bootstrap-providers/STANDARD.md#tests),
[service](../../../components/services/STANDARD.md#tests),
[secret store](../../../components/secret_stores/STANDARD.md#tests),
[identity provider](../../../components/identity-providers/STANDARD.md#tests),
[state store](../../../components/state-stores/STANDARD.md#tests)).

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

/// The settings structs of the plugin's kinds, for DrasiLib's builder.
pub use extensions::settings;

#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
```

The crate compiles the modules of `src/extensions/`, so the program and the
library share one copy of the source; a plugin written as its own crate keeps
its modules in it. Its `plugin()` returns the definition of
[mod.rs](stockroom/src/extensions/mod.rs), `settings` publishes the settings
structs of
[Generate settings structs for the plugin's kinds](#generate-settings-structs-for-the-plugins-kinds)
to programs that depend on the crate, and `export_plugin!(plugin())` exports
the library's entry points. The export is gated behind the crate's
`dynamic-plugin` feature, so that a host that links the crate does not export
duplicate symbols. `PluginDefinition` checks each factory when it is built,
and refuses the definition if:

- a factory declares host services that contradict each other;
- a factory declares activation credentials, bootstrap coordination or an
  owned-state inventory without returning the matching implementation, or
  returns one that it does not declare, or declares an owned-state inventory
  without `erases_owned_state`;
- a configuration schema, a component factory's or a bootstrap factory's,
  leaves a field undescribed or has a key that is not lowerCamelCase;
- an unpaired bootstrap factory declares a pairing;
- metadata breaks a role rule, for example by declaring the bootstrap ports
  that the Host adds, or management without a pause or stop update mode.

A linked plugin's `plugin()` therefore returns the error at once. A library
builds its definition once, when the Host first reads its metadata, so the
Host refuses the library when it loads it. A component's own handlers and
readers are checked when it is constructed. State store factories are never
exported: the export refuses a definition that publishes one, so link them
into the host.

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

Its only Drasi dependency is `drasi-plugin-sdk`, also among its development
dependencies, where it adds the `test-support` feature for the conformance
kit: a plugin crate never declares `drasi-lib` or `drasi-host-sdk`
([Author dynamic plugin components](#author-dynamic-plugin-components)).
Stockroom's own crate depends on both because it is the host. Set
`abi-version` to the value of `ABI_VERSION` in
[`drasi-plugin-abi`](../../../components/plugin-abi/src/lib.rs),
never to the package version. The export macro embeds the same value in the
binary, so build and registry tools can identify a library's ABI without
loading it. Until the ABI reaches 1.0, a host loads only a library whose ABI
major and minor versions equal its own. The version alone does not prove that
the host and the library agree on every data definition, so build them from the
same source revision. Every library exports the same set of extension tables,
whether or not it uses each interface; each table carries the ABI version in
its header, and a host refuses a library that lacks a table or exports a
malformed one. `name` names the artefact in a registry: lowercase
letters, digits and `-`.

Choose a package name to match what the plugin publishes. A package named
`drasi-<role>-<name>` may publish kinds only of that role. The SDK checks the
plugin ID you pass to `PluginDefinition::new*`, so pass the Cargo package
name, as drasi-core's plugins do with `env!("CARGO_PKG_NAME")`; for example,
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
`drasi_plugin_sdk::log`, and record spans and metrics through
`drasi_plugin_sdk::telemetry`
([plugin metrics](../../../docs/reference/telemetry.md#plugin-metrics)). A
component must not install its own logger, tracing subscriber or exporter.
Its hooks and owned workers run in the component's telemetry scope
([Keep background work owned](#keep-background-work-owned)). A record made
there goes to the component's log history in DrasiLib, where the host reads
it, as Stockroom reads its services' messages
([Run a service beside the graph](#run-a-service-beside-the-graph)), so its
text doesn't repeat the component ID: the feed's `next` logs
`warehouse feed kept its products: …` at `warn` when it cannot read its file,
and the history it lands in says which feed. A record made outside that
scope, in a request task or a `Drop`, goes to the host's logger and names the
component. Either way the record keeps its target, the module path that wrote
it, so a log filter can select a plugin's records by target. A loaded library
and a linked plugin behave alike. Log once, at
the layer that decides
([logging](../../../components/sources/STANDARD.md#errors-retries-and-observability)).

A definition can also describe the plugin to hosts and registries, without
affecting construction or compatibility: `with_presentation` gives the
plugin a display name, description and icon, `with_factory_presentation(kind,
presentation)` does the same for one declared factory, and `with_build_info`
replaces the build provenance the SDK embeds. The Host reads them as
`PluginLibrary::info`, for a linked or loaded plugin and in a metadata-only
scan. `with_io_workers(n)` asks for `n` worker threads for the plugin's own
I/O runtime, which the `DRASI_PLUGIN_WORKERS` environment variables override
([presentation and build information](../../../components/plugin-sdk/README.md#presentation-and-build-information)).

The [plugin SDK guide](../../../components/plugin-sdk/README.md)
contains export and factory examples, and the
[plugin interface reference](../../../docs/reference/plugin-interface.md)
lists the exported symbols, payload limits and loading rules.

#### Build release artefacts

A release artefact is the library built in release mode for one target, with
a metadata file beside it. The repository's `xtask` builds and publishes every
plugin of the drasi-core workspace: a crate with the `dynamic-plugin` feature
and a `[package.metadata.drasi-plugin]` declaration is a plugin, whatever its
name. A plugin package marked `publish = false`, such as a test component, is
listed but never built or published. From your `drasi-core` checkout, list
them:

```sh
cargo run --locked -p xtask -- list-plugins
```

```text
Dynamic plugins (33):
  SDK: 0.11.3, Core: 0.5.10, Lib: 0.9.3

  plugin/bootstrap-provider-http v0.11.3 (…/components/bootstrap-providers/http/Cargo.toml)
  …

Not built or published (publish = false):
  - drasi-identity-provider-test-fixture
  - drasi-test-components
```

Each line is `plugin/<name>` and the package version; the count and versions
follow the checkout. `cargo run --locked -p xtask -- build-plugins --release`
builds the published plugins into `target/release/plugins/`; add
`--target <triple>` to build for another target, into
`target/<triple>/release/plugins/`. For each library it writes
`<library>.metadata.json`: the Cargo `package` and published `name`, the
version, the SDK, core and lib versions, the target triple and the ABI version,
which it reads from the marker the export macro embedded and checks against the
declared `abi-version`. A library whose marker disagrees
is refused before anything is published.

xtask works on the Cargo workspace of the directory you run it in, so a
plugin that lives in its own workspace uses the same commands. Run drasi-core's
xtask from the plugin's directory with `--manifest-path`. From your Stockroom
copy's `plugin/` directory:

```sh
cargo run --locked --manifest-path ../../drasi-core/Cargo.toml -p xtask -- list-plugins
```

```text
No dynamic plugins found.

Not built or published (publish = false):
  - stockroom-plugins
```

The starter's `plugin/Cargo.toml` sets `publish = false`, which keeps the
lesson's crate out of every build and publication. A plugin of your own leaves
that line out; `build-plugins --release` then builds it into the plugin
workspace's target directory with its metadata file, and `publish-plugins`
publishes it, exactly as for a drasi-core plugin. Its metadata reports
`core_version` and `lib_version` as `unknown`, because neither `drasi-core`
nor `drasi-lib` is in a plugin's dependency graph. A host that scans a
directory for plugins loads only the files its `PluginLoaderConfig::file_patterns`
match, and the Host SDK's defaults (`DEFAULT_PLUGIN_FILE_PATTERNS`,
`libdrasi_*` and `drasi_*`) match only drasi-core's library names, so such a
host adds a pattern for yours; Stockroom loads its library by path instead.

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

A published plugin is an OCI artefact: content stored in an OCI registry, a
container registry such as GitHub's `ghcr.io`, beside images.
`cargo run --locked -p xtask -- publish-plugins` pushes each built library with
its metadata to `<registry>/plugin/<name>:<tag>`, where the tag is the package
version, optionally followed by `-<pre-release>` and an architecture suffix:

| Option or variable | Meaning |
|---|---|
| `--registry` | The registry and namespace, `ghcr.io/drasi-project` by default |
| `--release`, `--target`, `--plugins-dir` | Which built libraries to publish. Without `--plugins-dir`, xtask reads `<Cargo target directory>/[<triple>/]<debug\|release>/plugins`, where `build-plugins` writes them, so a `CARGO_TARGET_DIR` you set applies to both |
| `--pre-release <label>`, `--tag <tag>`, `--arch-suffix <suffix>` | The tag: `--tag` replaces the version and cannot be combined with `--pre-release`; without `--arch-suffix` the suffix comes from the libraries' target triple, such as `linux-amd64`, `darwin-arm64` or `windows-amd64` (GNU), with `linux-musl-amd64` for a musl triple and `windows-msvc-amd64` for an MSVC one. A host resolves only the tags of its own suffix |
| `--report <path>` | Write the publication's outcomes and the immutable OCI references to a file |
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

- **Keyless signing**, the default, signs with no key of your own. It uses
  the OIDC identity the machine already has, such as the token a GitHub
  Actions workflow receives, and the signing certificate records that
  identity. The signature is logged in Sigstore's public transparency log, a
  public, append-only record of signatures.
- **Key-based signing** uses the key in `COSIGN_KEY`: a private key path, or
  a reference to a key in a cloud key-management service (KMS).
- Verification uses `COSIGN_VERIFY_KEY` when you set it, and otherwise, after
  key-based signing, the public key of `COSIGN_KEY`. After keyless signing, it
  expects drasi-core's publishing workflow as the signer. To verify your own
  workflow's signature, set `COSIGN_VERIFY_CERTIFICATE_IDENTITY` (or
  `COSIGN_VERIFY_CERTIFICATE_IDENTITY_REGEXP`) and
  `COSIGN_VERIFY_CERTIFICATE_OIDC_ISSUER`.

The repository's
[publish workflow](../../../.github/workflows/publish-plugins.yml) runs these
steps for each release target: it builds the release libraries for the
target, logs in to the registry, and publishes with `publish-plugins --sign`,
signing keylessly as the workflow itself. Pushing
needs registry credentials and signing needs cosign and an identity, so this
step runs in your release pipeline rather than on your own machine. If a
release's signing fails after its artefacts were pushed, the
[signature repair procedure](../../../docs/contributing/plugin-signature-repair.md)
signs the existing artefacts without publishing them again.

#### Verify a plugin before the host loads it

Loading a library runs its code with the application's privileges
([Load trusted code at the host](#load-trusted-code-at-the-host)), so a host
decides whether to trust a library before it loads it. The Host SDK's
registry client, behind its `registry` feature, does the checks a download
needs:

- `OciRegistryClient::with_verifier(config, CosignVerifier::new(verification))`,
  with `verification.enabled` set to `true`, creates a client that checks each
  downloaded artefact's cosign signature. With verification disabled, as in
  `VerificationConfig::default()` and `OciRegistryClient::new`, every artefact
  reports `Unsigned`.
  The client uses the process's default rustls `CryptoProvider`, which the
  application installs first.
- `download_plugin` refuses an artefact whose ABI annotation, metadata and
  binary marker disagree or do not match the host, and returns the file's
  path with a `SignatureStatus`: `Verified` with the signer's issuer and
  subject, `Unsigned`, or `Tampered` when a signature exists but does not
  verify. `Verified` also requires the signed payload to name the artefact's
  manifest digest, so a valid signature made for another artefact is
  `Tampered`.
- The status only reports; the host decides. `matches_trusted_identity`
  compares a verified signer with a list of `TrustedIdentity` values, each an
  exact OIDC issuer and a subject pattern in which `*` matches anything.
  `VerificationConfig::effective_identities` gives drasi-project's GitHub
  Actions workflows when no identities are configured.

A host that installs plugins from a registry also finds the rest of what it
needs in the Host SDK. `registry::PluginResolver` picks the newest version
whose declared ABI the host supports, or checks a pinned one, before anything
is downloaded; `registry::LocalDirRegistry` resolves the same references from
a directory; and `lockfile` reads and writes a `plugins.lock` that records
each plugin's resolved version, digest and file name, for repeatable installs
([Host SDK registry](../../../components/host-sdk/README.md#oci-registry-and-signature-verification)).
Drasi Server applies these checks to its own plugins: by default it loads
only plugins whose cosign signature verifies from a trusted identity, and
checks each file against its lockfile. Its
[configuration reference](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/README.md#configuration-reference) lists the settings.

An application that loads libraries from disk without a registry pins them
instead: the instance host's plugin allowlist names each library's absolute
path with an optional SHA-256 digest, which the host checks before it loads
the library
([instance-host configuration](../../../components/instance-host/README.md#configuration-and-persistent-identity)).

**Summary.** The conformance kit has a suite for every role. The component
suites build an object through its factory as a Host does, with test doubles
of the Host services it declares, and drive it through the lifecycle,
disposal and configuration scenarios every production component passes; the
source and reaction suites also run against a loaded library. The provider
suites drive a bootstrap provider's sessions, a secret store's or identity
provider's requests and a state store's bundles. The rules no kit checks, the
external system and recovery claims are tested with your own tests. A plugin ships as its own crate with both library
types, a `dynamic-plugin` feature and a declaration of the ABI it is built
for, as Stockroom's `plugin/` crate does. xtask builds release artefacts for
the workspace it runs in, publishes them to an OCI registry and signs them
with cosign, and a host checks the ABI, the signature and the signer's
identity before it loads a library.

## Appendix A: Vocabulary

The book's terms, in alphabetical order. The project
[glossary](../../../docs/glossary.md) gives the vocabulary every Drasi document
shares.

| Term | Meaning |
|---|---|
| Activation | One run of a component, from a successful `start` to its `stop` |
| Admission | Acceptance of responsibility for input, possibly at a durable storage boundary |
| Assess / apply | Decide whether and at which boundary a configuration change can be made / make an accepted change at that boundary (`ComponentManagement` in process, `PluginManagement` in a plugin) |
| Bootstrap | Coordinated initial loading and handover to live/replayed input |
| Bootstrap edge | A connection from a bootstrap provider's `snapshot` output to a component's `bootstrap` input; it carries bootstrap sessions, never live data. A data edge carries its producer's starting state itself |
| Bootstrap input | A continuous model's input that receives its producer's starting state before any live input: bounded or quiescent for a volatile model, durable for the stateful runtime (`PluginBootstrapInput`; `PluginDurableBootstrapInput` for the durable profile) |
| Bootstrap provider | A component with the `BootstrapProvider` role and no data ports; it serves snapshots on a bootstrap output |
| Bootstrap session | One subscriber's snapshot request and the reply on that subscriber's edge: begin, records, then completion or failure |
| Capability handler | The typed object a plugin component returns, from an accessor whose default is `None`, for a capability its factory declares: its management, a continuous model's continuations or wakeups, a reaction's batches and others. It is present exactly when the capability is declared, which the SDK checks when it constructs the component |
| Catch-up | A returning persistent subscriber's request for the changes after its saved position, answered from the source's history or by a re-read |
| Change class | The class a schema gives a setting with `Field::change` (`x-drasi-change`): `state`, the default, when the setting changes what the component emits or keeps; `runtime` when it changes only how the object runs; `live` when the running object can take it in place |
| Checkpoint | A state-store commit point: the processing state of a query or continuous model committed together with the input position it reflects (`SourceCheckpoint`, `QueryPublicationCheckpoint`); recovery resumes from the last one |
| Claim / capability | What a component says about itself: a capability, such as `persistence` or `outputIdentity(durable)`, that it provides or requires at a site (the component, a port or a resource slot). The graph matches claims on every edge as it binds |
| Completion | What a reaction's successful `handle` means (`ReactionCompletion`): `Handled`, the effect is done, or `Accepted`, the destination has taken the input and finishes it later |
| Component | An instance of one of the five graph-component roles in that graph: a source, continuous model (a query is one), reaction, service or bootstrap provider |
| Component description | A component's relational facts (`ComponentDescription`): what relates it to specific other components, such as its bootstrap ports, a source's coordination offer and element identity, and its permanent-failure policy. Its guarantees, such as whether its progress survives a restart, the producer identity its outputs carry and what its inputs require, are its claims, which sit beside the description in its `InstanceDeclaration`. The graph checks each edge against both |
| Component ID / name | Immutable UUID / exact editable name unique within an instance |
| Component-log runtime | A `ComponentLogRuntime`: captures each component's recent log messages through its subscriber layer, for `subscribe_component_logs_by_name` |
| Composite bootstrap | Provider objects that `CompositeBootstrapProvider` combines for one query, with namespaced initialization state and one completion boundary |
| Configuration change | The journaled record of one accepted request: what it added, updated and removed, its update plans and its directives |
| Conformance kit | The plugin SDK's `testing` module (feature `test-support`): a suite for each role that builds the plugin's component or resource as the Host does, binds test doubles (`TestHost`) for the Host services it declares, and runs the role's standard scenarios against it; the source and reaction suites also run against a loaded library. A delivery reaction and a stateful continuous model's runtime are tested in a running graph |
| Continuous model | A component that keeps its state up to date from the changes on its inputs and writes changes on its outputs when that state changes; a definition lists them under `continuousModels` |
| Continuous Query | A continuous model that evaluates a Cypher or GQL query and emits result changes; its descriptor carries the Continuous Query flag (`is_continuous_query()`), and it is not a separate role. "Query" alone means one |
| Control message / readiness | A low-volume notification between connected components (`ControlNotification`) / whether a component that declares readiness has reported `Ready`; until it does, it is still starting |
| Cursor | A committed position in a producer's output: its producer identity, including its epoch, and a committed sequence (`OutputCursor`). A snapshot is taken at one and a replay continues after one; paged reads continue after a key, not a cursor |
| Data schema | The labels and properties of the records a source publishes (`SourceSchema`), described by its `SourceSchemaReader`; not its configuration schema |
| Dataset namespace | The data namespace stored in `ElementReference.namespace`: a dataset name the source chooses or receives, or a plugin component's ID, as the warehouse feed and the reorder-priority model use; never a component's editable name |
| Declaration | What a factory's pure `declare` returns for one configuration (`InstanceDeclaration`): the claims the instance provides and requires at its sites, its relational facts (its component description) and its fingerprints |
| Delivery failure | A reaction's failed `handle`, classified by its `DeliveryFailure` class. A transient failure is retried in place with backoff, a permanent one follows the reaction's permanent-failure policy, and a skip that a delivery reaction recorded under its declared skip policy is reported as skipped. A failure with no class is retried like a transient one, with no attempt limit, even with an explicit `permanent`, `configuration` or `authentication` kind (a `ClassifiedError`). Only a panic, an interruption, a closed or broken plugin activation, or an in-process `LifecycleError` of a kind that is not retried fails the reaction ([failure kinds](../../../docs/reference/errors.md#failure-kinds)) |
| Delivery position | Where one delivered operation sits in its delivery stream (`DeliveryPosition`, a `DeliveryItem`'s `position`): the stream, the batch's sequence, the operation within the batch and the batch's size, with the producer's epoch for an at-least-once item over a volatile producer or the output generation of a durable query producer. A destination deduplicates by the whole position or by `DeliveryItem::id`, never by the stream, sequence and operation alone. Not a source position |
| Delivery reaction | A reaction the Host hands one operation at a time (`HostServices::delivery_reaction`). For an exactly-once input the Host's `DeliveryRunner` records each operation's completion, so a retried input resumes at its first unfinished operation; an at-least-once input keeps no Host record, so the destination deduplicates and a retried input starts again at its first operation. A transactional one commits each operation's effect in the host's transaction |
| Delivery tracking | A reaction's record, kept by its `DeliveryRunner`, of which operations of each input it has completed, so that after a failure or a restart it resumes at the first unfinished one |
| Derived setting | A configuration field the graph fills in, such as a source's output `stream`; a definition never writes it |
| Descriptor | A component's `ComponentDescriptor`: its ID and its ports, fixed for its life |
| Desired / observed | Accepted intent / the realized and running state |
| Element | A namespace-qualified graph node or relationship |
| Envelope | One identified change set with system metadata, context, and lineage |
| Factory / resource | Code that constructs a component from a specification / a graph-owned object bound to one of a component's dependency slots, such as a state store, a journal or a progress owner; `ResourcePurpose` says what it is to the component |
| Failure kind | One of the seven values of `drasi_contracts::FailureKind`: `transient`, `permanent`, `configuration`, `authentication`, `resetRequired`, `unsupported` and `cancelled`; only `transient` and `cancelled` are retried on the same owner. In-process and plugin errors get their kinds by different rules ([failure kinds](../../../docs/reference/errors.md#failure-kinds)) |
| Fence | Prevent further use of an owner whose state or operation outcome cannot yet be trusted |
| Fingerprints | The state and runtime fingerprints a factory's `declare` returns for a configuration; a change of the state fingerprint rebuilds the component's state, a change of the runtime one replaces its object, or makes the change across a stop when the live object allows it, keeping its data |
| Frontier | An accepted progress boundary, such as an element's latest effective time or a merger's emitted time |
| Gap policy | What a subscriber of a lossy QoS or retained pipe does when an entry it needs was dropped: fail (`strict`) or skip it with a logged, counted notice (`skipWithNotification`) |
| Generation | One constructed object for a component; replacement invalidates old handles |
| Graph | The authoritative owner of components, connections, resources, and lifecycle |
| Graph definition | One YAML document that names each component, its kind, its settings and what it reads; DrasiLib compiles it into stored configuration and derives IDs, ports, streams and connections |
| Handling | Completion of the work the reaction promises |
| Handover boundary | The source positions a snapshot covers, reported as watermarks at completion; the subscriber skips live changes within it |
| Health | `Healthy`, `Degraded` (running with a retryable failure, such as a reaction retrying a delivery), `Unavailable` or `Unknown` |
| Host | "The Host", with a capital H, is the Host SDK code (`drasi-host-sdk`) in the host program: it loads plugins, binds their services and drives their components. A lowercase "host" is the host program, the application that embeds DrasiLib |
| Host service | A capability the Host provides to a plugin component, such as committed progress, component state or source admission. A factory declares it in `Capabilities::services` (indexed processing in `Capabilities::indexed_processing`); source progress, admission, output snapshots, processing, credentials and component state arrive at construction in `ServiceBindings`, and the others, such as a delivery reaction's runner, reaction batching, bootstrap coordination and activation credentials, through their own interfaces |
| Identity provider | A resource that supplies identities and credentials; a definition declares it under `identityProviders` |
| Incarnation | When one numbering of an output began, in microseconds since the Unix epoch; the graph assigns it, and a producer's changes are ordered by incarnation, then sequence; see [replay positions](#distinguish-input-output-and-replay-positions) |
| Indexed processing | The host-owned stores a continuous model receives as `HostProcessing` when its factory declares `Capabilities::indexed_processing` |
| Input bindings | A component's incoming edges, each an input port, the producer's output and that output's stream (`InputBinding`); a plugin receives them with `input_binding_updates` or `binds_inputs` |
| Instance | A `DrasiLib` value: it owns one graph, and has its own instance ID and runtime |
| Isolation group | The components a definition places in one child instance, run in its own supervised process |
| Journal | Retained transport entries and the progress of their subscribers |
| Keyed input | An input that records, for each producer identity, the last position it handled, so that it can recognize a repeat; it requires an output identity of its producer |
| Keyless signing | Signing with cosign without a key of your own: the signing certificate records the OIDC identity of the machine that signs, such as a GitHub Actions workflow, and the signature is logged in Sigstore's public transparency log |
| Kind | The name of a registered factory, written `<publisher>.<role>/<name>`, such as `drasi.source/postgres-changes`; a definition names one for each component |
| Kind lists | The four lists a kind publishes (`KindCapabilities`, with `FactoryMetadata::with_kind_capabilities`): what every instance of the kind provides and requires, and what one may provide or require, depending on its configuration. Every declaration must lie within them |
| Late subscriber | A subscriber added while its producer runs; it gets its own session and handover boundary |
| Lease | A retained right or reservation with an explicit lifetime, such as a bounded output reader or a storage-operation reservation |
| Lifecycle hooks | `initialize` prepares an object once; `start` and `stop` begin and end an activation; `pause` and `resume` hold processing temporarily; `dispose` retires the object |
| Local provider | A provider connected directly to a query's `bootstrap` input; as the query's only bootstrap edge, the query's inputs are never asked |
| Metric registration context | A `MetricRegistrationContext`: one host metrics recorder and the instruments registered with it, shared by every instance that uses the recorder |
| Middleware type | The `kind` of a middleware entry, such as `parseJson`; not a factory kind |
| Orphan | Stored data whose owner the configuration no longer has; pruned in the background at each start |
| Outbox | Retained committed output that a query publishes again after a restart until its subscribers accept it |
| Output alias | A label for a selected output in a subscriber's configuration; not its producing component's identity |
| Owner | The one object responsible for a piece of state or a resource: it writes the state and decides when its writes commit, or it must finish the resource's cleanup. A query's index bundle owns its indexes, checkpoint and outbox; a `QuerySourceProgress` is a progress owner; a `DeliveryRunner` owns a reaction's completion records |
| Paired provider | A bootstrap provider opened by its source's coordinator from the source's own settings, so its snapshot hands over to that source's live changes |
| Permanent-failure policy | Stall (stop at that input and fail the reaction) or Skip (acknowledge it without delivering, and count it) |
| Plugin | A library that registers one or more factories, each implementing a kind, built with `drasi-plugin-sdk` and loaded by a host from a dynamic library or linked statically; trusted in-process code, not a sandbox, and not itself a running component |
| Port / edge / pipe | A data or bootstrap boundary of a component / a declared connection / its transport implementation |
| Port view | The graph's record of a producer's subscribers' saved positions; the producer resumes from it and confirms its upstream history only up to the oldest position a running subscriber saved |
| Position | A location in a source's own change history, such as a PostgreSQL LSN; it says where data came from, not that anyone has processed it |
| Predictable component ID | An ID derived from a component's instance, name, kind, state fingerprint, producers and stores, so it comes back on every start while those stay the same (`with_predictable_component_ids`) |
| Probe | A type a conformance test writes for the kit: a `SourceProbe` makes a source's upstream produce an event, a `ReactionProbe` builds a reaction's inputs and watches its destination, which it may also make fail, and a `ModelProbe` builds a model's inputs and checks its outputs |
| Producer identity | The identity of the stream an output publishes: durable (it and its positions survive a restart) or volatile (it changes with each construction); a component that attaches no producer progress claims no identity |
| Progress | An acknowledged, persisted position: how far a subscriber or a reaction has durably handled its input |
| Publication | One consistent `GraphInspection`: a sequence number, the desired graph, and every component's observed state |
| Publisher | The owner of a kind's namespace, the part before the dot: `drasi` for the kinds drasi-core ships, `stockroom` for the starter's |
| QoS channel | One retained channel with named subscribers, each with its own progress, and explicit delivery/retention policy |
| Quiesce / erase | Park processing with ownership retained / dispose with `StateIntent::Erase`, deleting everything a component holds when it is removed or an update resets its state |
| Quiescent / durable provider | A bootstrap provider that only streams records, consistent while writers are quiet / one whose completion hands over to a saved source position and state |
| Re-read check | A source's answer to whether a returning subscriber's saved position is still in the history it re-reads (`SourceRereadCheck`) |
| Reaction | A component that receives changes and acts on them outside the graph; it has no data outputs |
| Reaction batch | Inputs of one reaction port that the Host collects up to the limits its batch handler gives (`ReactionBatching`) and delivers in one `PluginReactionBatching::handle_batch` call |
| Reader | Something that reads a snapshot: a bounded, point-in-time read of retained state or output, such as a reaction's `SnapshotReader`; it does not subscribe |
| Receipt | A record of a particular accepted or completed operation at a named boundary |
| Reconciliation | Work that brings the running components and resources toward an accepted desired definition |
| Record | Immutable schema-defined identity and image bytes |
| Recovery | Resuming retained state after an interruption, without discarding it, from the last checkpoint |
| Recovery domain | The owners whose state and progress must remain consistent with each other |
| Recovery requirement / recovery contract | A requirement (`RecoveryRequirement`) states the guarantees every input reaching a subscriber must have across a failure scope; the graph checks it against each component's recovery contract (`ComponentRecovery`), what the component actually built |
| Relational fact | A fact in a component's description about how it relates to the components it connects to, such as a reaction's permanent-failure policy |
| Relay | A source that serves each downstream session from the provider on its `bootstrap` input and completes it with its own handover boundary |
| Release artefact | A plugin library built in release mode for one target, with its metadata, ready to publish to an OCI registry and sign with cosign |
| Replay receipts | A persistent journal's record of which outputs of its producer, by identity and logical sequence, it has already accepted, so that it recognizes an output the producer publishes again after a restart |
| Reset | Discarding a component's saved state because it no longer matches its source or configuration. A reset outside an update plan (`autoReset`, `resetConfiguration`) always rebuilds the state from a bootstrap and is refused without one. In an update plan (Chapter 18), `Rebootstrap` rebuilds from the component's starting state when its factory can rebuild state; `Reset` discards the state without a snapshot: a factory that rebuilds state re-reads its input journals from their retained start, and any other component starts empty and reads on from where it stopped |
| Resource plugin | A plugin factory that supplies a resource rather than a graph component: a state store, secret store or identity provider (`ProviderFactory`) |
| Resource purpose | What a resource is to its user, described by `ResourcePurpose`: for example a store itself (`StateStore`), state kept in it (`State`) or a checkpoint |
| Resource role | One of the three roles for resources a definition declares: state store, secret store or identity provider |
| Result node | The graph node a query publishes for one result row, with one property per `RETURN` alias |
| Role | What an implementation does: one of the eight values of `drasi_contracts::Role`, the five graph-component roles (`ComponentRole`) and the three resource roles (`ResourceRole`) |
| Row signature | The evaluator's identity for a result row; it becomes the node's opaque identity within its output's dataset namespace, not its JSON value |
| Schema | What a port's records are: their version, encoding and definition, as a `SchemaDescriptor`; both ends of a connection must declare the same one |
| Secret store | A resource that supplies secret values; a definition declares it under `secretStores` |
| Seed / apply / merge | Create a new instance's configuration from a definition / move an existing instance to a definition / add and update from a definition without removing anything |
| Sequence floor | The sequence a component's output must continue above when the component is built again in a running host (`StartContext::output_sequence_floors`); the graph refuses an output at or below it |
| Served source | The source whose namespace and stream a bootstrap provider's records use; the graph supplies it from the edge, never from configuration |
| Service | A component with no data ports whose work is its `run` method; the graph drops `run` at a pause or stop and runs it again afterwards |
| Snapshot input | A reaction input that receives its producer's current contents at every start, on the reaction's bootstrap port, then the changes after them |
| Snapshot output | A bootstrap output, conventionally `snapshot`, on which a provider or relaying source answers sessions and a query serves its committed results |
| Source | A component that brings changes into the graph from an external system; its plugins are `drasi-source-*` crates |
| Starting state | What a new subscriber's results are built from before it follows its producer's changes: a bootstrap session's records, or the producer's current contents |
| State store | A resource that supplies indexed and key-value state; a definition declares it under `stateStores` and selects it with `stateStore` |
| Stateful continuous model | A continuous model built on the plugin SDK's `StatefulContinuousModel` runtime, which owns its storage, recovery, bootstrap and output readers; the plugin supplies only its `ContinuousModelLogic` |
| Storage scope / partition | Where application state is stored / which component or named application store owns it |
| Stream | An ordered sequence emitted by one producer output |
| Subscriber / subscribe | A component that receives another component's output through an edge, such as a continuous model (a query, for example) or a reaction; it subscribes when the edge is added and unsubscribes when the edge is removed, without affecting the producer's other subscribers |
| Telemetry profile | Which traces and metrics Drasi records: `Off` (default), `Basic`, `Debug`, or `Persistence`; logging is configured separately |
| Telemetry scope | The component context the SDK runs a plugin component's hooks and owned workers in. Each log record and span made there belongs to the component: DrasiLib keeps the record in that component's log history, and its text doesn't repeat the component ID |
| Temporary store | A state store a definition marks `temporary: true`: DrasiLib gives it a new, empty subdirectory of the instance's temporary directory, fills its location setting, and removes it at shutdown. It never provides `persistence` |
| Tracing subscriber | The process's single global `tracing` collector, which filters log messages and spans and writes them out; see [Set up logging](#set-up-logging) |
| Update plan | A `ComponentUpdatePlan`: whether a change is made in place, across a stop, or by replacing the object, and what happens to its state |
| Watermark | A source boundary known to be covered by a coordinated snapshot |

## Appendix B: API and example navigation

Use the generated API reference for signatures and exhaustive options:

```sh
cargo doc --locked -p drasi-lib --no-deps --open
```

For plugins, generate the plugin SDK's and the Host SDK's reference too:

```sh
cargo doc --locked -p drasi-plugin-sdk -p drasi-host-sdk --no-deps --open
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
| Test time-dependent continuous models | `test-support`, `ContinuousModelTestControl`, `with_continuous_model_test_control_by_name`; [Test controls](../../../docs/reference/test-controls.md), [tests](../../tests/queries/query_test_control.rs) |
| Select inputs through the query API | `Query::with_input_by_name`, `with_input_port_by_name`; [chaining and initialization](#chain-maintained-outputs) |
| Normalize data | `MiddlewareModel`; [middleware guide](../../../docs/reference/middleware-model.md) |
| Reorder source time | `SourceTimeMergeModel`; [time-merge guide](../../../docs/reference/time-merge.md) |
| Retain transport and retry identity | `QosChannel`, `SourceAdmission`, `RetainedPipe`; [QoS guide](../../../docs/reference/pipe-qos.md) |
| Share source recovery | `InputPositionPolicy`; [Host bindings and recipes](../../../components/host-sdk/README.md#handled-input-progress-and-position-policy) |
| Load initial data over the graph | `BootstrapProviderComponent`, `BootstrapRelay`, `Query::with_bootstrap_provider`; [bootstrap providers](#connect-a-bootstrap-provider) and [graph bootstrap](../../src/graph/bootstrap.rs) |
| Bootstrap a query from another query | The upstream query's `snapshot` output; [initial data sources](#choose-where-a-querys-initial-data-comes-from) |
| Attach or combine provider objects | `QueryBootstrapResource`, `SubscriberBootstrapProvider`, `CompositeBootstrapProvider`; [query bootstrap contracts](../../src/graph/query/bootstrap.rs) |
| Pair source-owned initialization | `HostServices::bootstrap_coordination`, `Factory::bootstrap_coordination`, `SourceBootstrapCoordination`, `PluginSourceBootstrapCoordinator`, `PairedBootstrapFactory`; a paired provider node on the source's `bootstrap` input; [pair a provider](#pair-a-provider-with-its-source) and [Host coordination](../../../components/host-sdk/README.md#source-bootstrap-coordination) |
| Supply login credentials to a component | `IdentityProvider`, `IdentityResource`, `identity` recipe, `CredentialService`; [supply credentials](#supply-credentials-to-a-component) and [Host identity](../../../components/host-sdk/README.md#identity-and-credentials) |
| Publish handled input progress in memory | `ComponentRecovery::with_volatile_input_progress`; [input-progress cases](../../tests/recovery/input_progress.rs) |
| Recover a result view | `drasi_lib::application::snapshot_input`; [recover a keyed view](#recover-a-keyed-view-at-every-start) |
| Complete reaction work | `DeliveryRunner`; [persistent Stockroom](stockroom/src/persistence.rs) |
| Preserve transactions | `SourceTransactionBuilder`, `TransactionModel`, `SharedStorageGroup`; [transaction guide](../../../docs/reference/transaction-model.md) |
| Supply state and credentials | Secret store, identity provider and state store plugins; `HostManagementResources::with_provider_instance`, `DrasiLibBuilder::with_state_store`, `with_provider_registry`; [resource plugins](../../../components/host-sdk/README.md#resource-plugins-secret-stores-identity-providers-and-state-stores) |
| Describe and save an application | `GraphDefinition`, `DrasiLibBuilder::with_definition_yaml`, `with_parameters`, `seed_outcome`, `apply_definition`, `preview_definition`, `export_definition`, `management`; [graph definitions](#describe-the-application-as-a-graph-definition) and [managed configuration](../../../docs/reference/managed-configuration.md) |
| Follow configuration changes | `configuration_changes`, the `drasi.source/configuration-changes` source; [accept a revision](#accept-a-revision-then-reconcile-it) |
| Prune data no component owns | `DrasiLib::pruning_status`, `pruning_updates`; [orphan pruning](#prune-data-no-component-owns) |
| Inspect running state | `DrasiLib::inspect_graph`, `GraphInspector`, `graph_info`, `inspect_inventory`, `ComponentGraphView`, `list_continuous_models`, `list_reactions`; [health monitor](stockroom/src/cli.rs) |
| Discover source data | `DrasiLib::get_source_schema_by_name`, `graph_schema`; [metadata](#expose-metadata-without-exposing-secrets) |
| Configure logging and read component logs | `init_default_subscriber`, `ComponentLogRuntime`, `LogPolicy`, `DrasiLibBuilder::with_component_logging`, `DrasiLib::subscribe_component_logs_by_name`; [Set up logging](#set-up-logging), and Stockroom printing its services' messages in [connect.rs](stockroom/src/connect.rs) ([Run a service beside the graph](#run-a-service-beside-the-graph)) |
| Export traces and metrics | `TelemetryOptions`, `TelemetrySettings`, `TelemetryProfile`, `MetricRegistrationContext`, `otel-context` feature; [setup steps](#enable-observability-in-your-application), [observability example](../../../examples/lib/observability/README.md), [telemetry reference](../../../docs/reference/telemetry.md) |
| Observe committed query progress | `DrasiLib::continuous_model_progress_metrics`; [progress measurements](#follow-pressure-and-progress); [Drasi Server telemetry](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/docs/telemetry-configuration.md) |
| Understand internal data representation and flow | [Internal data design](../computation-graph-data-design.md): records, standard schemas, transport, query transformations, persistence and replay |
| Handle public failures | `DrasiError`, `error::OperationFailures`, `GraphError`, lifecycle reports |
| Author and export a plugin | `PluginComponent`, `PluginSource`, `PluginContinuousModel`, `PluginReaction`, `PluginService`, `Factory`, `PluginDefinition`, `export_plugin!`; [plugin authoring](#author-dynamic-plugin-components) and the [plugin SDK guide](../../../components/plugin-sdk/README.md) |
| Write a source, reaction or continuous model plugin | `config::Schema`, `config::Field`, `DerivedSetting`, `DeclareRequest`, `GraphChangeCodec`, `GraphChangeBatch`, `DeliveryFailure`, `DeliveryHandler`, `PluginTransactionalDeliveryReaction`, `GraphProducerIdentity`, `continuous_model::StatefulContinuousModel`, `continuous_model::configuration_fields`, `OutputRetention`, `OPTION_FIELDS`, `ContinuousModelUpdates`, the typed handlers `PluginContinuations`, `PluginWakeups` and `PluginDurableOutput`; [source](#20-write-a-source-plugin), [reaction](#21-write-a-reaction-plugin) and [continuous model](#22-write-a-continuous-model-plugin) chapters, [tracked.rs](stockroom/src/extensions/tracked.rs), [reorder_list.rs](stockroom/src/extensions/reorder_list.rs) and [src/extensions](stockroom/src/extensions/mod.rs) |
| Declare host services | `Capabilities::services`, `HostServices`, `ServiceBindings`; [host services](#declare-host-services) |
| Generate settings structs for a plugin's kinds | `drasi_plugin_sdk::settings::generate` and `check`; [settings structs](#generate-settings-structs-for-the-plugins-kinds) and [settings.rs](stockroom/src/extensions/settings.rs) |
| Publish a source's data schema | `PluginSource::source_schema_reader`, `SourceSchemaReader`, `SourceSchema`; [data schema](#publish-the-feeds-data-schema) |
| Take a change while a plugin component runs | `PluginManagement`, `update_planning::BoundaryPlanner`, `update_planning::confirm_update`; [live changes](#take-a-change-while-the-component-runs) |
| Let a returning subscriber catch up from a source's history | Re-read: `ComponentDescription::with_rereads`, `Capabilities::reread_check`, `SourceRereadCheck`; [re-read check](#let-a-returning-subscriber-re-read-the-sources-history). Paired catch-up: `BootstrapCoordination::catch_up`, `PluginSourceBootstrapCoordinator::catches_up` and `open_catch_up`; [catch-up](#catch-up-a-returning-subscriber) |
| Report readiness and exchange control messages | `ControlSender`, `PluginControlHandler`, `CreatedComponent::control_handler`, `Capabilities::control` and `readiness`; [readiness](#report-readiness-through-control-messages) |
| Deliver reaction inputs in batches | `HostServices::reaction_batching`, `PluginReaction::batching`, `PluginReactionBatching` (`policy`, `handle_batch`), `ReactionBatching`; [batches](#deliver-inputs-in-batches) |
| Start a continuous model from its input's state | `Capabilities::bounded_bootstrap`, `PluginBootstrapInput`, `BootstrapInput`, `BoundedBootstrapCuts`; [starting state](#start-from-the-inputs-current-state) and [priority.rs](stockroom/src/extensions/priority.rs) |
| Know which producer each input reads | `PluginInputBindings`, `Capabilities::input_binding_updates`, `binds_inputs`; [input bindings](#know-which-producer-each-input-reads) |
| Write a bootstrap provider plugin | `BootstrapFactory`, `BootstrapFactoryMetadata`, `BootstrapOutputDescription`, `BootstrapSession`, `SubscriberScope::of_request`, `QuiescentBootstrapProvider`, `DurableBootstrapProvider`, `SnapshotWorker`, `PairedBootstrapFactory`, `BootstrapFactoryEntry`, `PluginSourceBootstrapCoordinator`; [bootstrap provider chapter](#23-write-a-bootstrap-provider-plugin) and [snapshot.rs](stockroom/src/extensions/snapshot.rs) |
| Write a service or resource plugin | `PluginService`, `FactoryMetadata::service`, `DeclareRequest::bound`, `InstanceDeclaration::requiring`, `KindCapabilities::with_may_require`, `drasi_plugin_sdk::log`, `SecretStoreFactory`, `SecretStore`, `IdentityProviderFactory`, `IdentityProvider`, `StateStoreFactory` (`durability`), `ProviderFactoryMetadata` (`with_max_concurrency`), `PluginDefinition::with_providers`, `drasi_core::graph::StateStore`, `IndexBundle::with_cleanup`, `BundleCleanup`, `ScopedIndex`, `BlockingScope`, `storage_keys::owner_of`; [services and resources chapter](#24-write-services-and-providers), [summary.rs](stockroom/src/extensions/summary.rs), [secrets.rs](stockroom/src/extensions/secrets.rs), [identity.rs](stockroom/src/extensions/identity.rs) and [ledger.rs](stockroom/src/ledger.rs) |
| Own plugin workers | `drasi_plugin_sdk::contracts::runtime::workers` (`own_component_worker`, `spawn_component_worker`, `join_owned_worker`, `StopSignal`), `PauseControl`, `PauseGate`, `ActivationScope`, `passive_lifecycle!`; [owned workers](#keep-background-work-owned) |
| Load plugin libraries | `drasi_host_sdk::plugins::load`, `PluginLibrary`, `PluginComponentFactory::specification`; [network.rs](stockroom/src/network.rs), [connect.rs](stockroom/src/connect.rs) and [Host SDK](../../../components/host-sdk/README.md#plugins) |
| Package a plugin as a library | `export_plugin!`, `[package.metadata.drasi-plugin]`; [the library crate](stockroom/plugin/src/lib.rs) and [export and version the library](#export-and-version-the-library) |
| Test a plugin | `drasi_plugin_sdk::testing`: `SourceConformance` and `SourceProbe` ([a source](#test-the-feed-with-the-conformance-kit)), `ReactionConformance` and `ReactionProbe` ([a reaction](#test-the-notifier-with-the-conformance-kit)), `ContinuousModelConformance`, `ModelProbe`, `KindDeclarations` and `claim_sets` ([a continuous model](#test-the-models-with-the-conformance-kit)), `BootstrapConformance`, `SnapshotExpectation` and `PairedBootstrapConformance` ([a bootstrap provider](#test-the-provider-with-the-conformance-kit)), `ServiceConformance`, `create_request` and `contexts` ([a service](#run-a-service-beside-the-graph)), `secret_store_conformance`, `identity_conformance`, `StateStoreConformance` and `StateStoreCase` ([a state store](#write-a-state-store)), `TestHost`, `OptionalService` and `DISPOSE_MATRIX`; `drasi_host_sdk::plugins::conformance::LoadedTarget`; [what the kit checks](#test-a-plugin-with-the-conformance-kit), the [kit reference](../../../docs/reference/plugin-interface.md#test-a-plugin) and [conformance.rs](stockroom/src/extensions/conformance.rs) |
| Build, sign, publish and verify a plugin | `cargo run --locked -p xtask -- build-plugins`, `publish-plugins --sign`, run from the plugin's own workspace with `--manifest-path`; `drasi_host_sdk::registry` (`OciRegistryClient`, `CosignVerifier`, `TrustedIdentity`, `PluginResolver`, `LocalDirRegistry`) and `drasi_host_sdk::lockfile`; [release artefacts](#build-release-artefacts), [signing](#sign-and-publish-to-a-registry) and [host verification](#verify-a-plugin-before-the-host-loads-it) |
| Choose an integration | [Plugin catalogue](../../../docs/reference/plugins.md); [component catalogue](../../../components/PLUGINS.md); [available integrations](#available-integrations) |
| Build a graph from a definition with linked plugins | `PluginLibrary::from_definition`, `PluginLibrary::register_factories`, `HostManagementResources`, `DrasiLibBuilder::with_definition`; [Connect external systems](#9-connect-external-systems) and [connect.rs](stockroom/src/connect.rs) |
| Run components in child processes | A definition's `isolation` groups; [process isolation](#run-components-in-a-separate-process), [instance host](../../../components/instance-host/README.md) and [bridges](../../../components/bridge/README.md) ([design](../../../components/bridge/DESIGN.md)) |
| Change the library implementation | [Maintainer's guide](../computation-graph-maintainers-guide.md) |

## Appendix C: Query-language essentials

Drasi's Cypher and GQL parsers target continuous graph calculations. Choose
the language with the query plugin's `language` setting (`cypher`, the default,
or `gql`), or with `Query::cypher` or `Query::gql` in the query builder. GQL means Graph Query Language, not GraphQL.
`language` is a state setting: changing it rebuilds the query's results, and
it decides which functions the query can call.

### Clauses and patterns

The two languages share patterns and differ in how a query works on its rows
after matching:

| Cypher | GQL | Use |
|---|---|---|
| `MATCH (p:Product)` | The same | Select nodes by label and bind a variable |
| `MATCH (p)-[:STORED_IN]->(w)` | The same | Follow a relationship, including a declared synthetic join |
| `OPTIONAL MATCH` | The same | Preserve a row when the optional part is absent; missing values are null |
| `WHERE` | `WHERE` after a `MATCH`, `FILTER` anywhere after it | Filter the matched bindings or the rows built from them |
| `WITH` | `LET name = expression` to add a value, `YIELD` to keep only some, `NEXT` to start a new part from the previous `RETURN` | Work on intermediate values; Cypher refuses a `MATCH` after `WITH`, and GQL a `MATCH` or `WHERE` after `NEXT` |
| `RETURN` | `RETURN`, with an optional `GROUP BY` | Define the maintained result fields and aliases |
| Aggregates `sum`, `count`, `min`, `max`, `avg` and `collect` | The same, without `collect` | Maintain values over a group, which the non-aggregate expressions of the projection form; GQL's `GROUP BY` names the group explicitly |

An ungrouped `sum` in the final `RETURN`, such as
`MATCH (p:Product) RETURN sum(p.quantity) AS total`, keeps its one row: when
the last product leaves, the total returns to its default 0 rather than the
row being deleted, and a change from 0 to 0 prints nothing. The same `sum` in
a `WITH` (`MATCH (p:Product) WITH sum(p.quantity) AS total RETURN total`)
adds a row for its first contributor and removes it when the last one leaves.
Aggregate rows in query output carry flags that say whether they hold such a
default value (Chapter 4); they describe that row, not a rule to delete it.

A continuous result is a changing set of rows. Sort and page a local view;
`ORDER BY`, `LIMIT`, and `SKIP` are not supported by this query model.
Query clauses read and calculate: both parsers refuse `SET` and `DELETE` (the
Cypher parser says `no SET clause: a continuous query is read-only`), and
changes enter only through sources. Only the first part's `MATCH` is solved,
so query construction refuses a Cypher `MATCH` after `WITH`
(`Unsupported query feature: MATCH after WITH`), and the GQL parser refuses a
`MATCH` after `NEXT`.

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
`=` and `<>` compare two nodes or two relations by identity: they are equal
when they are the same element, whatever their properties.
Ordering comparisons (`<`, `<=`, `>`, `>=`) compare numbers with numbers,
strings with strings in Unicode code point order (`'a' < 'b'` is true),
durations with durations (a month counts as 30 days), and dates and times of
every kind with each other. Any other pair, such as a string and a number or
null and anything, has no order: every ordering comparison of it is false, so
`"3" < 5` is false rather than an error.
Integer arithmetic that overflows, and `%` by zero, are evaluation errors,
never a wrapped value. A list index before the list's start, such as
`[1, 2, 3][-4]`, is null.
The starter's `sum(p.quantity)` returns a floating-point total, so its JSON
result is `3.0` even when the input was integer `3`.

### Function families

| Need | Cypher | GQL |
|---|---|---|
| Numeric calculation | Arithmetic operators, `abs`, `ceil`, `floor`, `round`, `sign`, `rand` | Arithmetic operators, `abs`, `ceil`, `floor`, `round` |
| Conversion and missing values | `toInteger`, `toFloat`, `toString`, `toBoolean`, `coalesce`, `nullIf` | `cast`, `coalesce`, `nullIf` |
| Strings | `size`, `toUpper`, `toLower`, `trim`, `left`, `right`, `substring`, `replace`, `split` | `size`, `upper`, `lower`, `trim`, `left`, `right`, `substring`, `replace`, `split` |
| Lists | `size`, `head`, `last`, `tail`, `range`, `reduce`, aggregate `collect` | `size`, `last`, `reduce` |
| Time values | `date`, `datetime`, `localdatetime`, `time`, `localtime`, `duration`, `duration.between` | `date`, `zoned_datetime`, `local_datetime`, `zoned_time`, `local_time`, `duration`, `duration_between` |
| Delayed/expiring conditions | `drasi.trueFor`, `drasi.trueLater`, `drasi.trueNowOrLater`, `drasi.trueUntil` | The same |
| Previous/rolling values | `drasi.previousValue`, `drasi.previousDistinctValue`, `drasi.slidingWindow` | The same |
| Historical element versions | `drasi.getVersionByTimestamp`, `drasi.getVersionsByTimeRange`, with a state store that keeps the archive (`enableArchive: true` on `drasi.state-store/rocksdb`) | The same |

String functions such as `size`, `substring` and `right` count characters,
not UTF-8 bytes. `range` counts down with a negative step and refuses a zero
step. `min` and `max` skip a row whose argument is null and keep the group's
value. A `duration` such as `PT1.25S` keeps its fraction of a second, to the
nanosecond.

Each language registers its own functions: the
[Cypher registrations](../../../functions-cypher/src/lib.rs) and
[GQL registrations](../../../functions-gql/src/lib.rs) list them for this
checkout, with their exact names. The query builder adds the `drasi.*`
temporal functions to both languages
([future.rs](../../../core/src/evaluation/functions/future.rs)), and the
history functions only when the query's state store keeps an archive
([past.rs](../../../core/src/evaluation/functions/past.rs)). Use them with
the [executable language examples](../../../shared-tests/src) when choosing
an expression beyond the book's tested queries.

### More than one query

Fan one source output into several query components, each with a distinct
component ID and output stream. Each query owns its own indexes and result
identity. The application's slowest required downstream path can still apply
backpressure; independent queries are not a promise of isolated resources.

Chaining needs no conversion: a query's output is graph-change data like a
source's, so connect it to the second query's `in` port. Each result row is a node with the
`Result` label (or its configured `result.label`) whose properties are the first query's `RETURN` aliases. Result
nodes are deleted when the upstream row retracts, and the
second query evaluates them with the same evaluator as any source. Use a single
query with `WITH` (in GQL, `LET` or `NEXT`) when the calculation fits one query; chain when the maintained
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
