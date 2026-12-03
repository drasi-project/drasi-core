# ComputationGraph runtime architecture review

This is a reviewable description of **what the source currently implements**, not a
proposal or a live heap dump. The diagrams include the main-graph query-hosting
consolidation. The generated inventory, matrix, and
namespace counts below are tied to a source fingerprint and can be refreshed.
Regenerating the data does **not** automatically verify or update these diagrams.

The plugin interface separation places shared values in `core-types` and plugin
messages/codecs in `components/contracts`. The inventory includes
those definition sites and resolves runtime re-exports to them; it does not
count aliases as additional implementations. Shared query construction and
result/read behavior lives in `components/query-common`; the query plugin and
DrasiLib's query APIs use that same implementation. Graph and storage transaction ownership
remain in the host/runtime packages shown below.

**Primary invariant: one application/root ComputationGraph per DrasiLib instance.**
Declared queries use an explicitly registered query factory from the query
plugin, and explicitly assembled graphs can use the same plugin. There is no
fallback evaluator. Query input/timer/output helpers are members of
that same root, not a
private graph with another driver. A component batch adds to the existing root.
Cloning DrasiLib or a control handle does not create a graph.

- [Interactive inventory, dependency matrix and LOC heatmap](runtime-architecture.html)
  (download/open locally; GitHub's file viewer does not execute HTML).
- [Complete cardinality matrix, CSV](runtime-dependencies.csv).
- [Machine-readable type/field/relationship baseline](runtime-architecture.json).
- [Existing design](computation-graph-design.md),
  [reference](computation-graph-reference.md), and
  [managed configuration](managed-configuration.md).

The HTML, JSON and CSV reports are repository artifacts, not part of the published
crate archive. CI checks their source fingerprint; regenerate them after changing
the runtime or shared contracts.

## 1. DrasiLib instance runtime

Arrows name **stored handles or verified runtime ownership paths**, not merely
method calls. Solid arrows are ownership/strong handles; dotted arrows are
weak views, publications, control access, or execution relationships. A number
counts connections **per owning object**, not globally unique allocations.
`0..1` includes construction, shutdown, or lease-transfer states; the root is
exactly one after successful initialization and before disposal.

```mermaid
flowchart TB
  app["Application<br/>0..* DrasiLib clones sharing one instance"]
  lib["DrasiLib<br/>drasi_lib::lib_core::DrasiLib"]
  app --> lib
  lib -->|"1 shared"| owner["InstanceGraph<br/>instance_id; closed; pending cleanup"]
  owner -->|"0..1 shared entry"| entry["Entry<br/>cancel + driver-state watches<br/>cleanup mutex; disposed flag"]
  entry -->|"1 shared"| slot["GraphSlot<br/>Mutex of optional graph"]
  entry -->|"0..1 owned JoinHandle"| driver["Root driver task<br/>GraphLease + caller-polled GraphRun"]
  slot -->|"0..1 when not leased"| root["ONE ROOT ComputationGraph<br/>__drasi_lib_runtime__<br/>owns all component membership"]
  driver -->|"0..1 leased graph; returned on lease drop"| root
  entry -->|"1 OnceLock; 0..1 initialized value"| ctl["GraphControl<br/>commands and publications, not another graph"]
  driver -.->|"publishes"| ctl
  lib -->|"1 shared"| runtime["Runtime<br/>DrasiLib API integration + services<br/>catalog; RuntimeFactory; Events<br/>cleanup_candidates, NOT membership registry"]
  runtime -->|"0..1 initialized parent"| handle["ComputationHandle"]
  handle -->|"shared reference to SAME entry"| entry
  lib -->|"1 each"| facades["SourceManager / QueryManager / ReactionManager<br/>graph-backed API facades"]
  facades -->|"shared Runtime"| runtime
  lib -->|"1"| inspect["InspectionAPI"]
  inspect -->|"shared Runtime"| runtime
  view["ComponentGraphView<br/>read-only inspection view"]
  view -.->|"Weak Runtime; no owned topology"| runtime
  runtime -.->|"reads coherent root publications"| ctl
  lib -->|"1 shared OnceLock; 0..1 value"| management["Management<br/>optional desired-definition driver + store"]
  management -.->|"mutates SAME root through graph control"| root
  lib -->|"shared instance services"| services["RuntimeConfig; StateGuard<br/>MiddlewareTypeRegistry; ComponentLogRegistry<br/>running/is_shutdown flags; event broadcaster"]
  runtime -->|"shared or cloned handles"| services
  root -->|"0..* query components"| query["PluginComponentProxy + selected query plugin<br/>one evaluator per query"]
  query -->|"0..1 initialized evaluator"| engine["drasi-core ComputationQuery<br/>shared query evaluator"]
  query -->|"borrowed processing services"| processing["Host/Core processing owner<br/>actual provider, transaction and cleanup"]
  root -->|"query-specific members"| helpers["Subscription readers; scheduled input; results outlet<br/>generation-fenced lifecycle groups"]
  runtime -.->|"assembles; does not execute"| query
  runtime -.->|"assembles and controls"| helpers
  root -->|"immutable declaration resource"| declaration["QueryDeclaration<br/>identity, selected providers, defaults and typed preparation failure<br/>no driver or query execution"]
  query -->|"optional compatibility metadata"| declaration
  root -->|"0..* other components"| native["Source / Transformer / Sink / Service<br/>same root controller and owned node tasks"]
```

**Read the two slot/lease edges as an exclusive transfer, not two copies.**
`GraphSlot` temporarily contains `None` while its driver's `GraphLease` owns the
graph. The analogous pattern exists for component instances in the next diagram.
Stopping processing is not equivalent to disposing graph ownership.

Source anchors:
[DrasiLib](../src/lib_core.rs),
[instance owner and leases](../src/computation/instance.rs),
[Runtime initialization](../src/computation/runtime/mod.rs),
[configuration owner](../src/computation/runtime/configuration.rs),
[query assembly](../src/computation/runtime/query_assembly.rs),
[query plugin component](../../components/transformers/query/src/indexed.rs),
[Host query construction](../../components/host-sdk/src/computation/query.rs),
[query configuration shell](../src/computation/v1/query.rs),
[query API adapter](../src/computation/runtime/graph_query.rs),
[compatibility view](../src/component_graph/graph.rs).

## 2. ComputationGraph internals

This diagram expands the instance graph. Boxes marked **run-local**
live in the async execution state, not in a field of `ComputationGraph`. The field
matrix alone cannot reveal these erased future captures, so they are shown
explicitly here. A graph has one controller loop, not one thread per node.

```mermaid
flowchart TB
  cg["ComputationGraph"]
  cg -->|"1 desired declaration"| snapshot["GraphSnapshot<br/>component/edge/resource definitions"]
  cg -->|"0..* stable runtime slots"| nodes["NodeSnapshot / EdgeSnapshot<br/>ids; order; generations; protected/deferred sets"]
  cg -->|"0..* Arc handles"| slot["InstanceSlot<br/>id; generation<br/>captured configuration; optional QueryApi"]
  slot -->|"0..1 when idle"| instance["Instance<br/>Component + sequences by PortId<br/>inputs + outputs; attempted flag"]
  cg -->|"0..* owned providers by edge"| provider["dyn PipeProvider"]
  cg -->|"0..* shared factories by identity"| factory["dyn ComponentFactory"]
  cg -->|"0..* handles by ResourceId"| resources["ResourceHandle<br/>role + type-erased value + cleanup ownership"]
  cg -->|"0..* retained until cleanup succeeds"| pending["pending_resource_cleanup<br/>rejected_additions"]
  cg -->|"1 shared"| controlplane["ControlPlane<br/>connected-neighbor control<br/>generation-fenced bounded queues"]
  cg -->|"1 inspector handle"| inspector["ComputationInspector -> InspectionState"]
  cg -->|"1 sender each"| publications["watch latest values<br/>GraphSnapshot / ObservedGraph / GraphState<br/>GraphRegistrySnapshot"]
  inspector -.->|"coherent reads"| publications
  registry["GraphRegistrySnapshot<br/>captured config/status/membership<br/>weak resource and query API views"]
  publications -->|"latest registry value"| registry
  registry -.->|"does not retain replaced runtime objects"| slot
  registry -.->|"weak resource handles"| resources

  caller["Caller or owning task"]
  caller -->|"polls 1 run future"| run["GraphRun<br/>exclusive mutable borrow of graph<br/>control + publication handles"]
  run -.->|"borrows; does not clone"| cg
  run -->|"1 controller execution"| ops["Operations - run-local<br/>FuturesUnordered lifecycle/data work<br/>independent control futures<br/>active epochs, aborts, pending starts/stops"]
  consumer["GraphControl clones"]
  consumer -->|"1 cloned handle"| commands["CommandSender<br/>2 bounded lanes; 64 commands each"]
  commands -.->|"CommandReceiver - run-local<br/>ordinary mutations stay queued during construction<br/>additions and handle stops remain serviceable"| ops
  ops -.->|"replies + observations"| consumer
  ops -->|"0..* active operation leases<br/>at most 1 mutable lease per slot"| lease["InstanceLease<br/>returns Instance to slot on drop"]
  lease -->|"1 while active"| instance
  lease -.->|"1 shared return slot"| slot
  ops -->|"0..* handlers"| controlplane

  instance -->|"exactly 1 enum alternative"| component["Component"]
  component -->|"Source"| source["Box dyn Source"]
  component -->|"Transformer or Query"| transform["Box dyn Transformer"]
  component -->|"Sink"| sink["Box dyn Sink"]
  component -->|"Service"| service["Box dyn ComputationService"]
  component -->|"Deferred / Unresolved"| deferred["descriptor / factory recipe<br/>not an active implementation yet"]
  instance -->|"0..* per input/output binding"| endpoints["Incoming / Outgoing<br/>pipe endpoints + PipeGuard"]
  ops -->|"1 per running data operation"| budget["NodeWorkBudget - run-local<br/>yield after 64 work checkpoints"]
  provider -.->|"connects typed ports"| endpoints
  endpoints -->|"transport payloads"| envelope["ChangeEnvelope<br/>shared ChangeEvent + branch context"]
  transform -.->|"emits then delivery_completed<br/>continuations before input ack"| endpoints
  source -.->|"emits"| endpoints
  endpoints -.->|"delivers"| sink
```

During execution the controller retains cancellation-safe leases in its futures.
Commands can remain responsive while data/lifecycle work is pending. Each data
operation yields cooperatively, including synchronously ready sends and repeated
continuations; the controller polls commands fairly rather than always giving
data completions priority. Node budgets do not consume the controller task's
entire Tokio budget. Ordinary commands are not drained into an unbounded side
queue during slow construction. Control
work is separate from serialized mutable component work. Shared-channel
subscribers have independent cursors; a disconnected subscriber can still have
delivery obligations. An accepted emission is not proof of handling or a durable
external effect.

Cleanup is an awaited ownership operation. Failed cleanup keeps its owner for
retry. Dropping a `GraphRun` cancels and marks cleanup required; it cannot
magically await cleanup. Root `Entry` owns the instance driver, and the graph's
task registries own component work and cleanup. Query API handles do not own
another driver or scheduling algorithm.

Source anchors:
[graph fields and GraphRun](../src/computation/v1/graph.rs),
[controller slots, leases and Operations](../src/computation/v1/graph/controller.rs),
[resource contracts](../src/computation/v1/graph/specification.rs),
[registry](../src/computation/v1/graph/registry.rs),
[inspection](../src/computation/v1/inspection.rs),
[QoS transports](../src/computation/v1/qos_pipe.rs).

### Query execution detail

The query component and its evaluator are **not the same object**.
The one root graph owns the source subscription readers, ranked input,
selected query component, scheduled-work input, result outlet/catalog and
supporting resources. There is no nested query graph or transaction-container
query variant. Empty/uninitialized/failed states need not contain all of these
objects.

```mermaid
flowchart LR
  sources["Source subscriptions<br/>0..* readers"] --> ranked["1 ranked query input<br/>available-head ordering"]
  schedule["QueryScheduledSource<br/>committed due work"] --> query
  ranked --> query["PluginComponentProxy + selected query plugin"]
  query -->|"0..1 initialized query"| cq["drasi_core::computation::query_adapter::ComputationQuery"]
  cq -->|"1 owned evaluator"| evaluator["QueryEvaluator<br/>single implementation of query algorithms"]
  query -->|"revocable borrowed operation"| processing["Host/Core processing resource"]
  processing -->|"1 actual transaction"| txn["ComputationTransaction<br/>indexes, progress, results, schedules"]
  query -->|"0..* pending/replayed envelopes"| outlet["Query result outlet + QueryResultsCatalog"]
  outlet --> reactions["Root-hosted sinks<br/>or other catalog consumers"]
```

Ordering is over available inputs, not a global watermark over unseen events.
The transaction owns persisted processing state; delivery confirmation is a
separate step. Committed replay preserves logical identity without reevaluation.
Standalone `ContinuousQuery` shares the evaluator implementation; it is not
another evaluator algorithm hidden inside ComputationGraph.

The query's canonical rows, retained output and read/recovery helpers live in
`drasi-query-common`; there is no Host result mirror. Non-query scheduled
processing uses the same contracts-level committed wakeup policy and its
existing Host transaction, not another scheduler runtime. The view
transformer runs on the shared stateful transformer runtime: its inputs and
output associations live in its host stores, and its output is durable with a
persistent processing provider. It does not participate in transactions.

## 3. Matrix scope and interpretation

The **full matrix** is available in the offline HTML and CSV above. The HTML pages
both dimensions independently to avoid constructing a million-cell browser DOM.
Search row names for owners and column names for dependencies. Every scoped type
has a row, including zero-field structs, traits and aliases. Columns include
scoped types **and referenced boundary types**; boundary definitions are not
inventoried or recursively expanded. The JSON retains every field, source line,
enum variant, condition and ownership qualifier behind each populated cell.

**Scope:** named production structs, enums, unions, traits, trait aliases and type
aliases in all `lib/src` and `core/src` production modules, including private and
block-local declarations. Core coverage includes computation, query, evaluation,
path solving, models, interfaces, indexes, middleware and hashing: supporting
query-engine types are not hidden at the query-adapter boundary. It follows Rust module
declarations and `#[path]`, not just filesystem directory names. Definition-site
names can therefore differ from filenames and public re-exports. Associated
types, generic parameters, enum variants, closures, compiler-generated future
types, and monomorphizations are not independent nominal types in the inventory.
The inventory also includes shared values in `core-types`, plugin contracts in
`components/contracts`, and shared query ownership in
`components/query-common`. Other workspace crates (including AST/parsers,
function registration crates, plugins and Host SDKs), dependencies, examples and test-only modules are outside
the inventory; encountered dependency types remain visible as boundary columns.

This is **stored-runtime-dependency analysis**, not an import/call graph:

| Representation | Cell cardinality and meaning |
|---|---|
| `T`, `Box<T>`, locks/cells around `T` | `1` slot to `T`; wrapper mode recorded separately |
| `Arc<T>`, `Rc<T>` | `1` strong handle, **not** one globally unique allocation |
| `Option<T>`, `OnceLock<T>`, `Weak<T>` | `0..1`; weak counts a potentially live target |
| Collections / maps / slices | `0..*`; keys and values each contribute if typed |
| Fixed `[T; N]` | `N`; unresolved symbolic extents are explicitly diagnosed |
| Enum/union payload | variant-labelled potential range; alternatives are mutually exclusive |
| Watch / queued / oneshot channel payload | latest `1` / `0..*` / `0..1` reachable payloads; not ownership of a consumer |
| Future/task/callback | handle boundary, **not** an edge to eventual output or guessed captured objects |
| Trait object | edge to the trait contract, concrete implementation not statically inferred |
| Type alias | expand at field use; alias row itself has no separate object storage |

`+` separates contributions within the same representation; `OR` separates named
enum/union variants. Do not add mutually exclusive
variant alternatives or equate handle counts with unique object counts. Empty
cells mean **no inferred direct stored relationship**, not “cannot depend on.”
Primitives and transparent standard-library wrappers are omitted as target
columns. Function arguments, return values, trait bounds, `impl` relationships and
temporary method-local values do not by themselves create stored-runtime edges.
A custom generic wrapper is a direct target; its generic instantiations and
transitive members are not flattened into invented direct ownership.

The extractor uses `syn`, not compiler type checking or heap instrumentation.
It reports a **conditional union** across feature/platform branches, removes
provably test-only items, and records remaining `cfg` conditions. It expands the
identifier-declaration macros from their actual source templates; unsupported
item macros or duplicate conditional definitions stop generation. Derive and
attribute procedural macros are not expanded; their hidden implementation
details are outside this source-declaration inventory. The known numeric
conversion/comparison macros add implementations, not types; the extractor checks
that their templates still contain no type declarations. `lazy_static` declares
static values; its synthetic marker types are excluded like other macro-generated
implementation details. Static values themselves are not additional type definitions.

## 4. Namespace LOC heatmap

Open the **Namespace LOC heatmap** tab in the companion. Dark blue means smaller
namespaces and orange/red means larger namespaces; color uses a logarithmic scale
so small namespaces remain distinguishable. Tiles have equal area and display
exact counts. The alphabetical counts are also appended below.

“Code lines” are unique physical lines containing Rust tokens after removing
blank/comment-only/doc-comment and test-only item lines. Attributes, braces and
multiline literal spans count. Inline module lines belong to the innermost
namespace, so summing exclusive namespace counts does not double-count children.
Macros count where written, not once per expansion. This is a source-size signal,
not complexity, test coverage, allocated memory or CPU time.

## 5. Recurring review and divergence alarms

Review the human diagrams and machine diff together. A type-level cardinality
range cannot establish the invariant “exactly one root exists in this running
instance”; the construction/lease paths and runtime assertions must establish it.

| Expectation | What should trigger review | Existing evidence / proposed stronger check |
|---|---|---|
| One root per DrasiLib | another root-owning field, collection of application graphs, new root construction path | `InstanceGraph::initialize` rejects repeat initialization; [instance tests](../tests/computation_instance.rs). Add a runtime instance-identity assertion spanning all additions. |
| Queries do not create private runtimes | a query adapter gains an evaluator, private graph or driver | [Query assembly](../src/computation/runtime/query_assembly.rs), [query component](../src/computation/v1/query.rs) and [runtime lifecycle tests](../src/computation/runtime/lifecycle_tests.rs). Assert one inventory scope and preserve sibling generations, resources and output during replacement. |
| No shadow registry | manager/view gains owned membership/topology or mutation state | [ComponentGraphView](../src/component_graph/graph.rs). Inspect new incoming/outgoing edges to Runtime and graph snapshots. |
| One query algorithm | graph implements matching/projection/aggregation separately | [QueryEvaluator](../../core/src/query/evaluator.rs); [query adapter](../../core/src/computation/query_adapter.rs). Require adapter changes to preserve evaluator reuse. |
| Cleanup retains ownership | erased task/resource owner or removal of awaited cleanup | Instance/graph leases, rejected additions, resource cleanup maps. Add failure/cancellation-path evidence alongside each new owner. |
| Observation does not pin retired owners | weak registry/view edge becomes strong | [registry](../src/computation/v1/graph/registry.rs) and [inspection](../src/computation/v1/inspection.rs). Diff relationship modes, not only endpoint names. |
| Public names are not extra implementations | re-export counted as a second type or obsolete façade becomes runtime owner | Definition-site inventory and existing compatibility-path tests. |
| Configuration is not reconstructibility | new opaque provider/component passed off as persistable recipe | [managed configuration](managed-configuration.md). Review factory/resource recipes separately from runtime fields. |

Recommended recurring artifacts, **not claims of implemented enforcement**:
an owner/task/resource lifetime ledger; explicit architectural decision records
for exceptions; a root/nested scope census collected during integration tests;
and a per-change baseline diff of added types, strong/weak edges and namespace
size. Keep qualification evidence separate: see the
[remaining qualification work](computation-graph-remaining-work.md#testing-and-qualification).
A heatmap becoming red is a review prompt, not automatically an architectural bug.

### Regenerate and check

From the `drasi-core` repository root:

```sh
cargo run -p xtask --bin runtime-architecture
cargo run -p xtask --bin runtime-architecture -- --check
cargo test -p xtask --bin runtime-architecture
```

The first command preserves this hand-written preamble and replaces only the
generated section below, plus the HTML/JSON/CSV companions. The second fails if
any generated output differs. Review source diagnostics rather than treating a
successful refresh as proof of complete runtime knowledge. Update the two
ownership diagrams manually when construction, transfer, disposal or scheduling
changes. The fingerprint is a deterministic change detector, not a security hash;
there is no timestamp or absolute workstation path in the generated artifacts.
The fingerprint covers parsed Rust sources and all four scoped crate manifests.

<!-- GENERATED INVENTORY: cargo run -p xtask --bin runtime-architecture -->

## Alphabetical type inventory

Generated from **417 source files**; **1633 named types**. Source fingerprint: `fnv1a64:4e30c949a7d73379`.

Names below are definition-site paths, not duplicate public re-export paths. Block-local declarations use an explicit `<local@line>` lexical identifier because Rust provides no importable path for them. Traits and aliases are included, but are not extra runtime objects.

- `drasi_contracts::admission_messages::AdmissionReceipt` — struct; [source](../../components/contracts/src/admission_messages.rs#L81).
- `drasi_contracts::admission_messages::AdmissionRejection` — enum; [source](../../components/contracts/src/admission_messages.rs#L44).
- `drasi_contracts::admission_messages::PipeError` — enum; [source](../../components/contracts/src/admission_messages.rs#L7).
- `drasi_contracts::admission_messages::ProducerSession` — struct; [source](../../components/contracts/src/admission_messages.rs#L73).
- `drasi_contracts::admission_messages::ProducerStatus` — struct; [source](../../components/contracts/src/admission_messages.rs#L91).
- `drasi_contracts::binary_codec::Annotation` — struct; [source](../../components/contracts/src/binary_codec.rs#L626).
- `drasi_contracts::binary_codec::BinaryEnvelopeCodec` — struct; [source](../../components/contracts/src/binary_codec.rs#L39).
- `drasi_contracts::binary_codec::BinaryEnvelopeCodecError` — enum; [source](../../components/contracts/src/binary_codec.rs#L19).
- `drasi_contracts::binary_codec::Buffer` — struct; [source](../../components/contracts/src/binary_codec.rs#L341).
- `drasi_contracts::binary_codec::ByteCounter` — struct; [source](../../components/contracts/src/binary_codec.rs#L169).
- `drasi_contracts::binary_codec::Control` — struct; [source](../../components/contracts/src/binary_codec.rs#L431).
- `drasi_contracts::binary_codec::Descriptor` — struct; [source](../../components/contracts/src/binary_codec.rs#L394).
- `drasi_contracts::binary_codec::Frame` — struct; [source](../../components/contracts/src/binary_codec.rs#L669).
- `drasi_contracts::binary_codec::Identity` — struct; [source](../../components/contracts/src/binary_codec.rs#L358).
- `drasi_contracts::binary_codec::Image` — struct; [source](../../components/contracts/src/binary_codec.rs#L481).
- `drasi_contracts::binary_codec::LimitedBuffer` — struct; [source](../../components/contracts/src/binary_codec.rs#L189).
- `drasi_contracts::binary_codec::Metadata` — struct; [source](../../components/contracts/src/binary_codec.rs#L417).
- `drasi_contracts::binary_codec::Operation` — enum; [source](../../components/contracts/src/binary_codec.rs#L526).
- `drasi_contracts::binary_codec::Result` — type alias; [source](../../components/contracts/src/binary_codec.rs#L37).
- `drasi_contracts::binary_codec::Value` — enum; [source](../../components/contracts/src/binary_codec.rs#L617).
- `drasi_contracts::bootstrap::BootstrapCompletion` — struct; [source](../../components/contracts/src/bootstrap.rs#L22).
- `drasi_contracts::bootstrap::BootstrapPreparation` — enum; [source](../../components/contracts/src/bootstrap.rs#L97).
- `drasi_contracts::bootstrap::BootstrapSnapshot` — struct; [source](../../components/contracts/src/bootstrap.rs#L92).
- `drasi_contracts::bootstrap::BootstrapState` — trait; [source](../../components/contracts/src/bootstrap.rs#L28).
- `drasi_contracts::bootstrap::BootstrapStatus` — struct; [source](../../components/contracts/src/bootstrap.rs#L14).
- `drasi_contracts::bootstrap::BootstrapWatermark` — struct; [source](../../components/contracts/src/bootstrap.rs#L39).
- `drasi_contracts::bootstrap_session::BootstrapLabels` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L244).
- `drasi_contracts::bootstrap_session::BootstrapMarker` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L408).
- `drasi_contracts::bootstrap_session::BootstrapReplayError` — enum; [source](../../components/contracts/src/bootstrap_session.rs#L347).
- `drasi_contracts::bootstrap_session::BootstrapRequest` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L90).
- `drasi_contracts::bootstrap_session::BootstrapSessionEvent` — enum; [source](../../components/contracts/src/bootstrap_session.rs#L318).
- `drasi_contracts::bootstrap_session::BootstrapSessionId` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L59).
- `drasi_contracts::bootstrap_session::CatchUpFailure` — enum; [source](../../components/contracts/src/bootstrap_session.rs#L186).
- `drasi_contracts::bootstrap_session::Completion` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L415).
- `drasi_contracts::bootstrap_session::Failure` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L430).
- `drasi_contracts::bootstrap_session::SessionState` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L423).
- `drasi_contracts::bootstrap_session::SourceCatchUp` — struct; [source](../../components/contracts/src/bootstrap_session.rs#L138).
- `drasi_contracts::codec::Annotation` — struct; [source](../../components/contracts/src/codec.rs#L477).
- `drasi_contracts::codec::Control` — struct; [source](../../components/contracts/src/codec.rs#L295).
- `drasi_contracts::codec::Descriptor` — struct; [source](../../components/contracts/src/codec.rs#L253).
- `drasi_contracts::codec::EnvelopeCodec` — struct; [source](../../components/contracts/src/codec.rs#L45).
- `drasi_contracts::codec::EnvelopeCodecError` — enum; [source](../../components/contracts/src/codec.rs#L31).
- `drasi_contracts::codec::Frame` — struct; [source](../../components/contracts/src/codec.rs#L517).
- `drasi_contracts::codec::Identity` — struct; [source](../../components/contracts/src/codec.rs#L225).
- `drasi_contracts::codec::Image` — struct; [source](../../components/contracts/src/codec.rs#L345).
- `drasi_contracts::codec::ImageKind` — enum; [source](../../components/contracts/src/codec.rs#L338).
- `drasi_contracts::codec::LimitedBuffer` — struct; [source](../../components/contracts/src/codec.rs#L203).
- `drasi_contracts::codec::Metadata` — struct; [source](../../components/contracts/src/codec.rs#L284).
- `drasi_contracts::codec::Operation` — enum; [source](../../components/contracts/src/codec.rs#L382).
- `drasi_contracts::codec::Value` — enum; [source](../../components/contracts/src/codec.rs#L468).
- `drasi_contracts::component_data::EnvelopeMessage` — struct; [source](../../components/contracts/src/component_data.rs#L157).
- `drasi_contracts::component_data::InputEnvelope` — struct; [source](../../components/contracts/src/component_data.rs#L106).
- `drasi_contracts::component_data::OutputEnvelope` — struct; [source](../../components/contracts/src/component_data.rs#L114).
- `drasi_contracts::component_data::ReactionBatching` — struct; [source](../../components/contracts/src/component_data.rs#L34).
- `drasi_contracts::component_data::ReactionCompletion` — enum; [source](../../components/contracts/src/component_data.rs#L22).
- `drasi_contracts::component_data::WakeupSource` — trait; [source](../../components/contracts/src/component_data.rs#L16).
- `drasi_contracts::component_reference::ComponentReference` — enum; [source](../../components/contracts/src/component_reference.rs#L10).
- `drasi_contracts::component_state::ComponentStateError` — enum; [source](../../components/contracts/src/component_state.rs#L59).
- `drasi_contracts::component_state::StateMutation` — enum; [source](../../components/contracts/src/component_state.rs#L21).
- `drasi_contracts::component_state::StateValue` — struct; [source](../../components/contracts/src/component_state.rs#L54).
- `drasi_contracts::component_update::ComponentUpdateData` — enum; [source](../../components/contracts/src/component_update.rs#L21).
- `drasi_contracts::component_update::ComponentUpdateMode` — enum; [source](../../components/contracts/src/component_update.rs#L9).
- `drasi_contracts::component_update::ComponentUpdatePlan` — struct; [source](../../components/contracts/src/component_update.rs#L34).
- `drasi_contracts::configuration_constraint::ConfigurationConstraint` — struct; [source](../../components/contracts/src/configuration_constraint.rs#L12).
- `drasi_contracts::configuration_constraint::ConfigurationPosition` — struct; [source](../../components/contracts/src/configuration_constraint.rs#L208).
- `drasi_contracts::data::ChangeOperation` — enum; [source](../../components/contracts/src/data.rs#L447).
- `drasi_contracts::data::ChangeSet` — struct; [source](../../components/contracts/src/data.rs#L488).
- `drasi_contracts::data::ChangeSetId` — struct; [source](../../components/contracts/src/data.rs#L136).
- `drasi_contracts::data::ChangeSetRef` — type alias; [source](../../components/contracts/src/data.rs#L485).
- `drasi_contracts::data::EnvelopeId` — struct; [source](../../components/contracts/src/data.rs#L140).
- `drasi_contracts::data::PortId` — struct; [source](../../components/contracts/src/data.rs#L83).
- `drasi_contracts::data::Record` — struct; [source](../../components/contracts/src/data.rs#L382).
- `drasi_contracts::data::RecordId` — struct; [source](../../components/contracts/src/data.rs#L132).
- `drasi_contracts::data::RecordImage` — enum; [source](../../components/contracts/src/data.rs#L273).
- `drasi_contracts::data::RecordReference` — struct; [source](../../components/contracts/src/data.rs#L331).
- `drasi_contracts::data::RecordValidationError` — struct; [source](../../components/contracts/src/data.rs#L284).
- `drasi_contracts::data::RecordValidator` — trait; [source](../../components/contracts/src/data.rs#L309).
- `drasi_contracts::data::ResourceId` — struct; [source](../../components/contracts/src/data.rs#L84).
- `drasi_contracts::data::Schema` — struct; [source](../../components/contracts/src/data.rs#L362).
- `drasi_contracts::data::SchemaDescriptor` — struct; [source](../../components/contracts/src/data.rs#L173).
- `drasi_contracts::data::SchemaFingerprint` — struct; [source](../../components/contracts/src/data.rs#L162).
- `drasi_contracts::data::SchemaId` — struct; [source](../../components/contracts/src/data.rs#L79).
- `drasi_contracts::data::SchemaSpecification` — struct; [source](../../components/contracts/src/data.rs#L233).
- `drasi_contracts::data::SchemaVersion` — struct; [source](../../components/contracts/src/data.rs#L145).
- `drasi_contracts::data::UpdateSemantics` — enum; [source](../../components/contracts/src/data.rs#L440).
- `drasi_contracts::delivery::CursorEpoch` — enum; [source](../../components/contracts/src/delivery.rs#L54).
- `drasi_contracts::delivery::DeliveryBatch` — struct; [source](../../components/contracts/src/delivery.rs#L425).
- `drasi_contracts::delivery::DeliveryBatchIdentity` — struct; [source](../../components/contracts/src/delivery.rs#L151).
- `drasi_contracts::delivery::DeliveryGuarantee` — enum; [source](../../components/contracts/src/delivery.rs#L14).
- `drasi_contracts::delivery::DeliveryHandler` — trait; [source](../../components/contracts/src/delivery.rs#L381).
- `drasi_contracts::delivery::DeliveryId` — struct; [source](../../components/contracts/src/delivery.rs#L121).
- `drasi_contracts::delivery::DeliveryItem` — struct; [source](../../components/contracts/src/delivery.rs#L140).
- `drasi_contracts::delivery::DeliveryPosition` — struct; [source](../../components/contracts/src/delivery.rs#L316).
- `drasi_contracts::delivery::DeliveryScope` — struct; [source](../../components/contracts/src/delivery.rs#L77).
- `drasi_contracts::delivery_failure::DeliveryFailure` — struct; [source](../../components/contracts/src/delivery_failure.rs#L72).
- `drasi_contracts::delivery_failure::DeliveryFailureClass` — enum; [source](../../components/contracts/src/delivery_failure.rs#L29).
- `drasi_contracts::delivery_failure::PermanentFailurePolicy` — enum; [source](../../components/contracts/src/delivery_failure.rs#L149).
- `drasi_contracts::description::BootstrapAcceptance` — enum; [source](../../components/contracts/src/description.rs#L256).
- `drasi_contracts::description::BootstrapCompletionKind` — enum; [source](../../components/contracts/src/description.rs#L170).
- `drasi_contracts::description::BootstrapCoordination` — struct; [source](../../components/contracts/src/description.rs#L316).
- `drasi_contracts::description::BootstrapInputDescription` — struct; [source](../../components/contracts/src/description.rs#L281).
- `drasi_contracts::description::BootstrapOutputDescription` — struct; [source](../../components/contracts/src/description.rs#L216).
- `drasi_contracts::description::BootstrapProtocol` — struct; [source](../../components/contracts/src/description.rs#L144).
- `drasi_contracts::description::ComponentCapabilities` — struct; [source](../../components/contracts/src/description.rs#L34).
- `drasi_contracts::description::ComponentDescription` — struct; [source](../../components/contracts/src/description.rs#L378).
- `drasi_contracts::description::DependencyCapabilities` — type alias; [source](../../components/contracts/src/description.rs#L374).
- `drasi_contracts::description::DependencyRequirement` — struct; [source](../../components/contracts/src/description.rs#L367).
- `drasi_contracts::description::DurabilityRequirement` — enum; [source](../../components/contracts/src/description.rs#L359).
- `drasi_contracts::description::ElementIdentity` — struct; [source](../../components/contracts/src/description.rs#L205).
- `drasi_contracts::description::ElementNamespace` — enum; [source](../../components/contracts/src/description.rs#L191).
- `drasi_contracts::description::Incompatibility` — enum; [source](../../components/contracts/src/description.rs#L711).
- `drasi_contracts::description::InputDelivery` — enum; [source](../../components/contracts/src/description.rs#L94).
- `drasi_contracts::description::InputDescription` — struct; [source](../../components/contracts/src/description.rs#L125).
- `drasi_contracts::description::OutputDescription` — struct; [source](../../components/contracts/src/description.rs#L85).
- `drasi_contracts::description::OutputIdentity` — enum; [source](../../components/contracts/src/description.rs#L45).
- `drasi_contracts::description::OutputRelation` — struct; [source](../../components/contracts/src/description.rs#L73).
- `drasi_contracts::description::PortDescription` — enum; [source](../../components/contracts/src/description.rs#L132).
- `drasi_contracts::description::ProgressPersistence` — enum; [source](../../components/contracts/src/description.rs#L20).
- `drasi_contracts::description::ReplayAbility` — enum; [source](../../components/contracts/src/description.rs#L62).
- `drasi_contracts::description::ResourceCapabilities` — struct; [source](../../components/contracts/src/description.rs#L340).
- `drasi_contracts::description::ResourceDurability` — enum; [source](../../components/contracts/src/description.rs#L331).
- `drasi_contracts::description::ServedNamespace` — enum; [source](../../components/contracts/src/description.rs#L816).
- `drasi_contracts::element_image::ElementImage` — enum; [source](../../components/contracts/src/element_image.rs#L61).
- `drasi_contracts::element_image::ElementImageError` — enum; [source](../../components/contracts/src/element_image.rs#L27).
- `drasi_contracts::element_patch::ElementPatch` — struct; [source](../../components/contracts/src/element_patch.rs#L94).
- `drasi_contracts::element_patch::ElementPatchError` — enum; [source](../../components/contracts/src/element_patch.rs#L57).
- `drasi_contracts::element_patch::ElementPatchKind` — enum; [source](../../components/contracts/src/element_patch.rs#L23).
- `drasi_contracts::envelope::ChangeEnvelope` — struct; [source](../../components/contracts/src/envelope.rs#L333).
- `drasi_contracts::envelope::ChangeEvent` — struct; [source](../../components/contracts/src/envelope.rs#L294).
- `drasi_contracts::envelope::ContextContribution` — struct; [source](../../components/contracts/src/envelope.rs#L45).
- `drasi_contracts::envelope::ContextEntry` — struct; [source](../../components/contracts/src/envelope.rs#L39).
- `drasi_contracts::envelope::ContextValue` — enum; [source](../../components/contracts/src/envelope.rs#L28).
- `drasi_contracts::envelope::ControlMessage` — struct; [source](../../components/contracts/src/envelope.rs#L109).
- `drasi_contracts::envelope::Lineage` — struct; [source](../../components/contracts/src/envelope.rs#L220).
- `drasi_contracts::envelope::ProcessingContext` — struct; [source](../../components/contracts/src/envelope.rs#L87).
- `drasi_contracts::envelope::SystemMetadata` — struct; [source](../../components/contracts/src/envelope.rs#L134).
- `drasi_contracts::error::ContractError` — enum; [source](../../components/contracts/src/error.rs#L20).
- `drasi_contracts::error::OperationFailures` — struct; [source](../../components/contracts/src/error.rs#L130).
- `drasi_contracts::error::Result` — type alias; [source](../../components/contracts/src/error.rs#L127).
- `drasi_contracts::exchange::ControlOperation` — enum; [source](../../components/contracts/src/exchange.rs#L29).
- `drasi_contracts::exchange::QueryResult` — struct; [source](../../components/contracts/src/exchange.rs#L215).
- `drasi_contracts::exchange::ResultDiff` — enum; [source](../../components/contracts/src/exchange.rs#L173).
- `drasi_contracts::exchange::SourceControl` — enum; [source](../../components/contracts/src/exchange.rs#L13).
- `drasi_contracts::exchange::SourceEvent` — enum; [source](../../components/contracts/src/exchange.rs#L37).
- `drasi_contracts::exchange::SourceEventParts` — struct; [source](../../components/contracts/src/exchange.rs#L133).
- `drasi_contracts::exchange::SourceEventWrapper` — struct; [source](../../components/contracts/src/exchange.rs#L46).
- `drasi_contracts::failure_kind::ClassifiedError` — struct; [source](../../components/contracts/src/failure_kind.rs#L67).
- `drasi_contracts::failure_kind::FailureKind` — enum; [source](../../components/contracts/src/failure_kind.rs#L16).
- `drasi_contracts::graph_codec::ElementBeforeImage` — enum; [source](../../components/contracts/src/graph_codec.rs#L83).
- `drasi_contracts::graph_codec::GraphChangeCodec` — struct; [source](../../components/contracts/src/graph_codec.rs#L131).
- `drasi_contracts::graph_codec::GraphCodecError` — enum; [source](../../components/contracts/src/graph_codec.rs#L55).
- `drasi_contracts::graph_codec::GraphControl` — enum; [source](../../components/contracts/src/graph_codec.rs#L113).
- `drasi_contracts::graph_codec::GraphValidator` — struct; [source](../../components/contracts/src/graph_codec.rs#L709).
- `drasi_contracts::graph_codec::OrderedFuture` — struct; [source](../../components/contracts/src/graph_codec.rs#L106).
- `drasi_contracts::graph_codec::SourceChangeMetadata` — struct; [source](../../components/contracts/src/graph_codec.rs#L119).
- `drasi_contracts::graph_codec::result_change::ResultChange` — enum; [source](../../components/contracts/src/graph_codec/result_change.rs#L8).
- `drasi_contracts::graph_codec::result_node::ResultNodeError` — enum; [source](../../components/contracts/src/graph_codec/result_node.rs#L19).
- `drasi_contracts::graph_codec::result_node::ResultNodeProjector` — struct; [source](../../components/contracts/src/graph_codec/result_node.rs#L78).
- `drasi_contracts::graph_codec::result_node::ResultOperationMetadata` — struct; [source](../../components/contracts/src/graph_codec/result_node.rs#L41).
- `drasi_contracts::graph_codec::result_node::ResultProjection` — struct; [source](../../components/contracts/src/graph_codec/result_node.rs#L52).
- `drasi_contracts::graph_view::BoundOutput` — struct; [source](../../components/contracts/src/graph_view.rs#L572).
- `drasi_contracts::graph_view::ChangeNotification` — struct; [source](../../components/contracts/src/graph_view.rs#L263).
- `drasi_contracts::graph_view::ChangeRoute` — enum; [source](../../components/contracts/src/graph_view.rs#L101).
- `drasi_contracts::graph_view::GraphChange` — struct; [source](../../components/contracts/src/graph_view.rs#L111).
- `drasi_contracts::graph_view::GraphChangeBatch` — struct; [source](../../components/contracts/src/graph_view.rs#L579).
- `drasi_contracts::graph_view::GraphChangeKind` — enum; [source](../../components/contracts/src/graph_view.rs#L78).
- `drasi_contracts::graph_view::GraphElementKind` — enum; [source](../../components/contracts/src/graph_view.rs#L91).
- `drasi_contracts::graph_view::GraphViewError` — enum; [source](../../components/contracts/src/graph_view.rs#L53).
- `drasi_contracts::graph_view::OutputAlias` — struct; [source](../../components/contracts/src/graph_view.rs#L353).
- `drasi_contracts::graph_view::OutputAliases` — struct; [source](../../components/contracts/src/graph_view.rs#L364).
- `drasi_contracts::graph_view::ReactionOutput` — struct; [source](../../components/contracts/src/graph_view.rs#L332).
- `drasi_contracts::graph_view::ReactionOutputs` — struct; [source](../../components/contracts/src/graph_view.rs#L395).
- `drasi_contracts::identity::ComponentRole` — enum; [source](../../components/contracts/src/identity.rs#L42).
- `drasi_contracts::identity::ComponentSemanticKind` — enum; [source](../../components/contracts/src/identity.rs#L71).
- `drasi_contracts::identity::ImplementationIdentity` — struct; [source](../../components/contracts/src/identity.rs#L13).
- `drasi_contracts::identity::PluginIdentity` — struct; [source](../../components/contracts/src/identity.rs#L7).
- `drasi_contracts::input_position::InputPositionComparator` — trait; [source](../../components/contracts/src/input_position.rs#L7).
- `drasi_contracts::input_position::InputPositionPolicy` — struct; [source](../../components/contracts/src/input_position.rs#L17).
- `drasi_contracts::internal::change::ProcessingContext` — struct; [source](../../components/contracts/src/internal/change/mod.rs#L27).
- `drasi_contracts::internal::change::ProcessingContextNode` — struct; [source](../../components/contracts/src/internal/change/mod.rs#L21).
- `drasi_contracts::internal::change::StableIdBuilder` — struct; [source](../../components/contracts/src/internal/change/mod.rs#L74).
- `drasi_contracts::internal::typed_change::AddedRecord` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L236).
- `drasi_contracts::internal::typed_change::ChangeContractError` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L353).
- `drasi_contracts::internal::typed_change::ChangeEnvelope` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L860).
- `drasi_contracts::internal::typed_change::ChangeSchema` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L101).
- `drasi_contracts::internal::typed_change::ChangeSchemaKind` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L72).
- `drasi_contracts::internal::typed_change::ChangeSet` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L370).
- `drasi_contracts::internal::typed_change::ChangeSetId` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L179).
- `drasi_contracts::internal::typed_change::ChangeSetRef` — type alias; [source](../../components/contracts/src/internal/typed_change/mod.rs#L50).
- `drasi_contracts::internal::typed_change::DeletedRecord` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L320).
- `drasi_contracts::internal::typed_change::GraphRecord` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L191).
- `drasi_contracts::internal::typed_change::RecordData` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L208).
- `drasi_contracts::internal::typed_change::RecordIdentity` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L185).
- `drasi_contracts::internal::typed_change::SchemaFingerprint` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L92).
- `drasi_contracts::internal::typed_change::SchemaRef` — type alias; [source](../../components/contracts/src/internal/typed_change/mod.rs#L51).
- `drasi_contracts::internal::typed_change::SchemaVersion` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L78).
- `drasi_contracts::internal::typed_change::StableIdBuilder` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L937).
- `drasi_contracts::internal::typed_change::SystemMetadata` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L625).
- `drasi_contracts::internal::typed_change::SystemMetadataExtensions` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L590).
- `drasi_contracts::internal::typed_change::TraceMetadata` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L564).
- `drasi_contracts::internal::typed_change::UpdateMetadata` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L220).
- `drasi_contracts::internal::typed_change::UpdateSemantics` — enum; [source](../../components/contracts/src/internal/typed_change/mod.rs#L214).
- `drasi_contracts::internal::typed_change::UpdatedRecord` — struct; [source](../../components/contracts/src/internal/typed_change/mod.rs#L265).
- `drasi_contracts::internal::typed_change::adapters::ChangeAdapterError` — enum; [source](../../components/contracts/src/internal/typed_change/adapters.rs#L42).
- `drasi_contracts::internal::typed_change::adapters::QueryEnvelopeMetadata` — struct; [source](../../components/contracts/src/internal/typed_change/adapters.rs#L69).
- `drasi_contracts::internal::typed_change::canonical::CanonicalEncoder` — struct; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L68).
- `drasi_contracts::internal::typed_change::canonical::CanonicalEncodingError` — enum; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L40).
- `drasi_contracts::internal::typed_change::canonical::FloatBitsCapture` — struct; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L659).
- `drasi_contracts::lifecycle::ApplyError` — enum; [source](../../components/contracts/src/lifecycle.rs#L410).
- `drasi_contracts::lifecycle::Assessment` — enum; [source](../../components/contracts/src/lifecycle.rs#L345).
- `drasi_contracts::lifecycle::DisposeReason` — enum; [source](../../components/contracts/src/lifecycle.rs#L29).
- `drasi_contracts::lifecycle::Interrupted` — enum; [source](../../components/contracts/src/lifecycle.rs#L163).
- `drasi_contracts::lifecycle::LifecycleError` — struct; [source](../../components/contracts/src/lifecycle.rs#L68).
- `drasi_contracts::lifecycle::LifecycleResult` — type alias; [source](../../components/contracts/src/lifecycle.rs#L79).
- `drasi_contracts::lifecycle::OperationScope` — struct; [source](../../components/contracts/src/lifecycle.rs#L239).
- `drasi_contracts::lifecycle::StateIntent` — enum; [source](../../components/contracts/src/lifecycle.rs#L43).
- `drasi_contracts::lifecycle::StopMode` — enum; [source](../../components/contracts/src/lifecycle.rs#L17).
- `drasi_contracts::lifecycle::UpdateBoundary` — enum; [source](../../components/contracts/src/lifecycle.rs#L313).
- `drasi_contracts::output_follow::OutputFollow` — trait; [source](../../components/contracts/src/output_follow.rs#L44).
- `drasi_contracts::output_follow::OutputFollowHub` — struct; [source](../../components/contracts/src/output_follow.rs#L181).
- `drasi_contracts::output_follow::OutputFollowLimits` — struct; [source](../../components/contracts/src/output_follow.rs#L26).
- `drasi_contracts::output_follow::OutputSnapshotFollow` — struct; [source](../../components/contracts/src/output_follow.rs#L52).
- `drasi_contracts::output_follow::ReadResult` — type alias; [source](../../components/contracts/src/output_follow.rs#L24).
- `drasi_contracts::output_follow::SnapshotFollowProvider` — trait; [source](../../components/contracts/src/output_follow.rs#L71).
- `drasi_contracts::output_follow::Tail` — struct; [source](../../components/contracts/src/output_follow.rs#L133).
- `drasi_contracts::output_follow::TailFailure` — enum; [source](../../components/contracts/src/output_follow.rs#L82).
- `drasi_contracts::output_follow::TailReader` — struct; [source](../../components/contracts/src/output_follow.rs#L148).
- `drasi_contracts::output_follow::TailState` — struct; [source](../../components/contracts/src/output_follow.rs#L116).
- `drasi_contracts::output_identity::Candidate` — struct; [source](../../components/contracts/src/output_identity.rs#L125).
- `drasi_contracts::output_identity::Producer` — enum; [source](../../components/contracts/src/output_identity.rs#L54).
- `drasi_contracts::output_identity::ReplayRejection` — enum; [source](../../components/contracts/src/output_identity.rs#L38).
- `drasi_contracts::output_read::IndependentStateProvider` — trait; [source](../../components/contracts/src/output_read.rs#L365).
- `drasi_contracts::output_read::InputBinding` — struct; [source](../../components/contracts/src/output_read.rs#L42).
- `drasi_contracts::output_read::OutputCapability` — enum; [source](../../components/contracts/src/output_read.rs#L63).
- `drasi_contracts::output_read::OutputCursor` — struct; [source](../../components/contracts/src/output_read.rs#L127).
- `drasi_contracts::output_read::OutputEndpoint` — struct; [source](../../components/contracts/src/output_read.rs#L27).
- `drasi_contracts::output_read::OutputPortReaders` — struct; [source](../../components/contracts/src/output_read.rs#L425).
- `drasi_contracts::output_read::OutputReadError` — enum; [source](../../components/contracts/src/output_read.rs#L80).
- `drasi_contracts::output_read::OutputReaders` — struct; [source](../../components/contracts/src/output_read.rs#L456).
- `drasi_contracts::output_read::OutputReplay` — struct; [source](../../components/contracts/src/output_read.rs#L279).
- `drasi_contracts::output_read::OutputSnapshot` — struct; [source](../../components/contracts/src/output_read.rs#L212).
- `drasi_contracts::output_read::ReplayProvider` — trait; [source](../../components/contracts/src/output_read.rs#L413).
- `drasi_contracts::output_read::SnapshotProvider` — trait; [source](../../components/contracts/src/output_read.rs#L351).
- `drasi_contracts::output_read::StateProjector` — trait; [source](../../components/contracts/src/output_read.rs#L377).
- `drasi_contracts::output_read::StateScan` — type alias; [source](../../components/contracts/src/output_read.rs#L358).
- `drasi_contracts::output_read::WeakOutputPortReaders` — struct; [source](../../components/contracts/src/output_read.rs#L606).
- `drasi_contracts::output_read::WeakOutputReaders` — struct; [source](../../components/contracts/src/output_read.rs#L690).
- `drasi_contracts::pause::PauseControl` — struct; [source](../../components/contracts/src/pause.rs#L40).
- `drasi_contracts::pause::PauseGate` — struct; [source](../../components/contracts/src/pause.rs#L205).
- `drasi_contracts::pause::PauseState` — enum; [source](../../components/contracts/src/pause.rs#L25).
- `drasi_contracts::pause::Request` — struct; [source](../../components/contracts/src/pause.rs#L34).
- `drasi_contracts::port_formats::CataloguePort` — struct; [source](../../components/contracts/src/port_formats.rs#L53).
- `drasi_contracts::port_formats::PortFormatAlternative` — struct; [source](../../components/contracts/src/port_formats.rs#L45).
- `drasi_contracts::port_formats::PortFormatCatalogue` — struct; [source](../../components/contracts/src/port_formats.rs#L66).
- `drasi_contracts::port_formats::PortOverride` — struct; [source](../../components/contracts/src/port_formats.rs#L60).
- `drasi_contracts::ports::<local@268>::Specification` — struct; [source](../../components/contracts/src/ports.rs#L268).
- `drasi_contracts::ports::ComponentDescriptor` — struct; [source](../../components/contracts/src/ports.rs#L251).
- `drasi_contracts::ports::OutputProgress` — enum; [source](../../components/contracts/src/ports.rs#L29).
- `drasi_contracts::ports::PipeCapabilities` — struct; [source](../../components/contracts/src/ports.rs#L87).
- `drasi_contracts::ports::PipeCapability` — enum; [source](../../components/contracts/src/ports.rs#L41).
- `drasi_contracts::ports::PipeRequirements` — struct; [source](../../components/contracts/src/ports.rs#L69).
- `drasi_contracts::ports::PortDescriptor` — struct; [source](../../components/contracts/src/ports.rs#L177).
- `drasi_contracts::ports::PortDirection` — enum; [source](../../components/contracts/src/ports.rs#L23).
- `drasi_contracts::ports::PortKind` — enum; [source](../../components/contracts/src/ports.rs#L158).
- `drasi_contracts::primary_ports::PortPrimaries` — struct; [source](../../components/contracts/src/primary_ports.rs#L25).
- `drasi_contracts::producer_identity::GraphProducerIdentity` — struct; [source](../../components/contracts/src/producer_identity.rs#L10).
- `drasi_contracts::producer_identity::GraphProducerProgress` — struct; [source](../../components/contracts/src/producer_identity.rs#L102).
- `drasi_contracts::progress::SourceProgressKey` — enum; [source](../../components/contracts/src/progress.rs#L10).
- `drasi_contracts::progress::SourceProgressProvider` — trait; [source](../../components/contracts/src/progress.rs#L83).
- `drasi_contracts::progress::SourceProgressSnapshot` — struct; [source](../../components/contracts/src/progress.rs#L27).
- `drasi_contracts::progress::SourceProgressUpdates` — trait; [source](../../components/contracts/src/progress.rs#L64).
- `drasi_contracts::progress::SourceProgressView` — struct; [source](../../components/contracts/src/progress.rs#L94).
- `drasi_contracts::query_codec::DecodedQueryRow` — struct; [source](../../components/contracts/src/query_codec.rs#L113).
- `drasi_contracts::query_codec::ProjectionContext` — struct; [source](../../components/contracts/src/query_codec.rs#L164).
- `drasi_contracts::query_codec::ProjectionOperation` — struct; [source](../../components/contracts/src/query_codec.rs#L157).
- `drasi_contracts::query_codec::ProjectionScope` — struct; [source](../../components/contracts/src/query_codec.rs#L149).
- `drasi_contracts::query_codec::QueryChangeCodec` — struct; [source](../../components/contracts/src/query_codec.rs#L198).
- `drasi_contracts::query_codec::QueryCodecError` — enum; [source](../../components/contracts/src/query_codec.rs#L55).
- `drasi_contracts::query_codec::QueryInputOrigin` — enum; [source](../../components/contracts/src/query_codec.rs#L83).
- `drasi_contracts::query_codec::QueryOutputMetadata` — struct; [source](../../components/contracts/src/query_codec.rs#L92).
- `drasi_contracts::query_codec::QueryProjection` — struct; [source](../../components/contracts/src/query_codec.rs#L128).
- `drasi_contracts::query_codec::QueryRowKind` — enum; [source](../../components/contracts/src/query_codec.rs#L102).
- `drasi_contracts::query_codec::RecoveryPayload` — struct; [source](../../components/contracts/src/query_codec.rs#L192).
- `drasi_contracts::query_configuration::GraphQueryLanguage` — enum; [source](../../components/contracts/src/query_configuration.rs#L13).
- `drasi_contracts::query_configuration::QueryConfigurationSource` — trait; [source](../../components/contracts/src/query_configuration.rs#L123).
- `drasi_contracts::query_configuration::QueryExecutionSettings` — struct; [source](../../components/contracts/src/query_configuration.rs#L107).
- `drasi_contracts::query_configuration::QueryInputConfig` — struct; [source](../../components/contracts/src/query_configuration.rs#L20).
- `drasi_contracts::query_configuration::QueryResultConfig` — struct; [source](../../components/contracts/src/query_configuration.rs#L86).
- `drasi_contracts::query_identity::IdentityRecord` — struct; [source](../../components/contracts/src/query_identity.rs#L60).
- `drasi_contracts::query_identity::QueryIdentityError` — enum; [source](../../components/contracts/src/query_identity.rs#L46).
- `drasi_contracts::query_identity::QueryRecoveryIdentity` — struct; [source](../../components/contracts/src/query_identity.rs#L24).
- `drasi_contracts::query_joins::QueryJoinConfig` — struct; [source](../../components/contracts/src/query_joins.rs#L9).
- `drasi_contracts::query_joins::QueryJoinKeyConfig` — struct; [source](../../components/contracts/src/query_joins.rs#L35).
- `drasi_contracts::query_read::QueryDescription` — struct; [source](../../components/contracts/src/query_read.rs#L18).
- `drasi_contracts::query_read::QueryOutputObservation` — struct; [source](../../components/contracts/src/query_read.rs#L57).
- `drasi_contracts::query_read::QueryOutputView` — struct; [source](../../components/contracts/src/query_read.rs#L44).
- `drasi_contracts::query_read::QueryViewProvider` — trait; [source](../../components/contracts/src/query_read.rs#L108).
- `drasi_contracts::query_recovery::QueryHistoryError` — enum; [source](../../components/contracts/src/query_recovery.rs#L35).
- `drasi_contracts::query_recovery::QueryOptions` — struct; [source](../../components/contracts/src/query_recovery.rs#L99).
- `drasi_contracts::query_recovery::QueryPublicationMode` — enum; [source](../../components/contracts/src/query_recovery.rs#L90).
- `drasi_contracts::query_recovery::QueryRecoveryError` — enum; [source](../../components/contracts/src/query_recovery.rs#L105).
- `drasi_contracts::query_recovery::QueryRecoveryHead` — struct; [source](../../components/contracts/src/query_recovery.rs#L8).
- `drasi_contracts::query_recovery::QueryRecoveryPolicy` — enum; [source](../../components/contracts/src/query_recovery.rs#L83).
- `drasi_contracts::query_recovery::QueryRecoveryReader` — trait; [source](../../components/contracts/src/query_recovery.rs#L69).
- `drasi_contracts::query_recovery::QueryRecoveryView` — struct; [source](../../components/contracts/src/query_recovery.rs#L16).
- `drasi_contracts::reconnect::Backoff` — struct; [source](../../components/contracts/src/reconnect.rs#L81).
- `drasi_contracts::reconnect::BackoffPolicy` — struct; [source](../../components/contracts/src/reconnect.rs#L36).
- `drasi_contracts::reconnect::Reconnect` — trait; [source](../../components/contracts/src/reconnect.rs#L178).
- `drasi_contracts::reconnect::ReconnectStatus` — enum; [source](../../components/contracts/src/reconnect.rs#L168).
- `drasi_contracts::reconnect::Reconnection` — struct; [source](../../components/contracts/src/reconnect.rs#L202).
- `drasi_contracts::scheduling::CommittedSchedule` — struct; [source](../../components/contracts/src/scheduling.rs#L148).
- `drasi_contracts::scheduling::Deadline` — enum; [source](../../components/contracts/src/scheduling.rs#L194).
- `drasi_contracts::scheduling::FutureWakeup` — struct; [source](../../components/contracts/src/scheduling.rs#L199).
- `drasi_contracts::scheduling::PhysicalClock` — trait; [source](../../components/contracts/src/scheduling.rs#L126).
- `drasi_contracts::scheduling::Schedule` — struct; [source](../../components/contracts/src/scheduling.rs#L143).
- `drasi_contracts::scheduling::ScheduledRequest` — struct; [source](../../components/contracts/src/scheduling.rs#L25).
- `drasi_contracts::scheduling::ScheduledWork` — struct; [source](../../components/contracts/src/scheduling.rs#L75).
- `drasi_contracts::scheduling::ScheduledWorkToken` — struct; [source](../../components/contracts/src/scheduling.rs#L50).
- `drasi_contracts::scheduling::SystemPhysicalClock` — struct; [source](../../components/contracts/src/scheduling.rs#L132).
- `drasi_contracts::secret::SecretString` — struct; [source](../../components/contracts/src/secret.rs#L8).
- `drasi_contracts::snapshot::QueryResultSnapshot` — struct; [source](../../components/contracts/src/snapshot.rs#L6).
- `drasi_contracts::snapshot_consumer::SnapshotConsumer` — trait; [source](../../components/contracts/src/snapshot_consumer.rs#L10).
- `drasi_contracts::source_failure::SourceFailure` — enum; [source](../../components/contracts/src/source_failure.rs#L12).
- `drasi_contracts::source_schema::SourceSchemaReader` — trait; [source](../../components/contracts/src/source_schema.rs#L9).
- `drasi_contracts::source_transaction::ContextScope` — struct; [source](../../components/contracts/src/source_transaction.rs#L75).
- `drasi_contracts::source_transaction::Current` — struct; [source](../../components/contracts/src/source_transaction.rs#L667).
- `drasi_contracts::source_transaction::Group` — struct; [source](../../components/contracts/src/source_transaction.rs#L238).
- `drasi_contracts::source_transaction::PreparedSourceTransaction` — struct; [source](../../components/contracts/src/source_transaction.rs#L510).
- `drasi_contracts::source_transaction::ReplayProgress` — struct; [source](../../components/contracts/src/source_transaction.rs#L48).
- `drasi_contracts::source_transaction::SourceTransaction` — struct; [source](../../components/contracts/src/source_transaction.rs#L539).
- `drasi_contracts::source_transaction::SourceTransactionBuilder` — struct; [source](../../components/contracts/src/source_transaction.rs#L385).
- `drasi_contracts::source_transaction::SourceTransactionCodec` — struct; [source](../../components/contracts/src/source_transaction.rs#L672).
- `drasi_contracts::source_transaction::SourceTransactionError` — enum; [source](../../components/contracts/src/source_transaction.rs#L147).
- `drasi_contracts::source_transaction::SourceTransactionLimit` — enum; [source](../../components/contracts/src/source_transaction.rs#L141).
- `drasi_contracts::source_transaction::SourceTransactionLimits` — struct; [source](../../components/contracts/src/source_transaction.rs#L122).
- `drasi_contracts::source_transaction::SourceTransactionMetadata` — struct; [source](../../components/contracts/src/source_transaction.rs#L640).
- `drasi_contracts::source_transaction::StoredFrame` — struct; [source](../../components/contracts/src/source_transaction.rs#L272).
- `drasi_contracts::source_transaction::StoredOperation` — enum; [source](../../components/contracts/src/source_transaction.rs#L284).
- `drasi_contracts::source_transaction::StoredRecord` — struct; [source](../../components/contracts/src/source_transaction.rs#L292).
- `drasi_contracts::source_transaction::TransactionContext` — struct; [source](../../components/contracts/src/source_transaction.rs#L57).
- `drasi_contracts::table_key::TableKey` — struct; [source](../../components/contracts/src/table_key.rs#L6).
- `drasi_contracts::telemetry::BatchTraceParent` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L86).
- `drasi_contracts::telemetry::ResolvedTelemetry` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L328).
- `drasi_contracts::telemetry::Result` — type alias; [source](../../components/contracts/src/telemetry/mod.rs#L58).
- `drasi_contracts::telemetry::RootSampling` — enum; [source](../../components/contracts/src/telemetry/mod.rs#L181).
- `drasi_contracts::telemetry::SamplingRatio` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L189).
- `drasi_contracts::telemetry::TelemetryError` — enum; [source](../../components/contracts/src/telemetry/mod.rs#L41).
- `drasi_contracts::telemetry::TelemetryProfile` — enum; [source](../../components/contracts/src/telemetry/mod.rs#L140).
- `drasi_contracts::telemetry::TelemetryScope` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L419).
- `drasi_contracts::telemetry::TelemetryScopeRecord` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L427).
- `drasi_contracts::telemetry::TelemetrySettings` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L218).
- `drasi_contracts::telemetry::TraceLinkLimits` — struct; [source](../../components/contracts/src/telemetry/mod.rs#L60).
- `drasi_contracts::telemetry::catalogue::MetricDefinition` — struct; [source](../../components/contracts/src/telemetry/catalogue.rs#L169).
- `drasi_contracts::telemetry::catalogue::MetricKind` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L14).
- `drasi_contracts::telemetry::catalogue::MetricUnit` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L21).
- `drasi_contracts::telemetry::catalogue::ObservationDetail` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L6).
- `drasi_contracts::telemetry::catalogue::SpanDefinition` — struct; [source](../../components/contracts/src/telemetry/catalogue.rs#L118).
- `drasi_contracts::telemetry::execution::ExecutionContext` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L186).
- `drasi_contracts::telemetry::execution::ExecutionContextRecord` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L194).
- `drasi_contracts::telemetry::execution::TraceContextFields` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L22).
- `drasi_contracts::telemetry::execution::TraceContextV1` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L12).
- `drasi_contracts::telemetry::execution_scope::ComponentExecutionScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L46).
- `drasi_contracts::telemetry::execution_scope::EnteredScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L277).
- `drasi_contracts::telemetry::execution_scope::ExecutionScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L53).
- `drasi_contracts::telemetry::execution_scope::ScopedExecution` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L293).
- `drasi_contracts::telemetry::execution_scope::TraceContextAdapter` — trait; [source](../../components/contracts/src/telemetry/execution_scope.rs#L17).
- `drasi_contracts::telemetry::execution_scope::TraceContextGuard` — trait; [source](../../components/contracts/src/telemetry/execution_scope.rs#L14).
- `drasi_contracts::telemetry::facade::Context` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L65).
- `drasi_contracts::telemetry::facade::MetricRegistrationContext` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L70).
- `drasi_contracts::telemetry::facade::PluginMetricDefinition` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L17).
- `drasi_contracts::telemetry::facade::RegisteredMetric` — enum; [source](../../components/contracts/src/telemetry/facade.rs#L25).
- `drasi_contracts::telemetry::handled_branch::Branch` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L161).
- `drasi_contracts::telemetry::handled_branch::HandledBranchContext` — enum; [source](../../components/contracts/src/telemetry/handled_branch.rs#L67).
- `drasi_contracts::telemetry::handled_branch::HandledBranchDiagnostics` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L134).
- `drasi_contracts::telemetry::handled_branch::HandledBranchKey` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L151).
- `drasi_contracts::telemetry::handled_branch::HandledBranchLease` — trait; [source](../../components/contracts/src/telemetry/handled_branch.rs#L25).
- `drasi_contracts::telemetry::handled_branch::HandledBranchLimits` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L106).
- `drasi_contracts::telemetry::handled_branch::HandledBranchOutput` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L75).
- `drasi_contracts::telemetry::handled_branch::HandledBranchToken` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L18).
- `drasi_contracts::telemetry::handled_branch::HandledBranchTracker` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L191).
- `drasi_contracts::telemetry::handled_branch::HandledBranchTransport` — trait; [source](../../components/contracts/src/telemetry/handled_branch.rs#L43).
- `drasi_contracts::telemetry::handled_branch::HandledBranchUnavailable` — enum; [source](../../components/contracts/src/telemetry/handled_branch.rs#L56).
- `drasi_contracts::telemetry::handled_branch::LocalLease` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L514).
- `drasi_contracts::telemetry::handled_branch::Origin` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L169).
- `drasi_contracts::telemetry::handled_branch::Resolver` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L546).
- `drasi_contracts::telemetry::handled_branch::State` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L177).
- `drasi_contracts::telemetry::lifetime::<local@224>::Reporting` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L224).
- `drasi_contracts::telemetry::lifetime::Diagnostics` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L168).
- `drasi_contracts::telemetry::lifetime::Lifetime` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L19).
- `drasi_contracts::telemetry::lifetime::TelemetryDiagnostics` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L173).
- `drasi_contracts::telemetry::lifetime::TelemetryLifetime` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L15).
- `drasi_contracts::telemetry::lifetime::TelemetryLoss` — enum; [source](../../components/contracts/src/telemetry/lifetime.rs#L128).
- `drasi_contracts::telemetry::lifetime::TelemetryLossSnapshot` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L156).
- `drasi_contracts::telemetry::lifetime::TelemetryRetirement` — trait; [source](../../components/contracts/src/telemetry/lifetime.rs#L25).
- `drasi_contracts::telemetry::otel::OpenTelemetryContextAdapter` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L21); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel::OperationSampling` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L26); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel::TelemetrySampler` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L32); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor` — struct; [source](../../components/contracts/src/telemetry/otel_completed.rs#L30); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel_completed::Shared` — struct; [source](../../components/contracts/src/telemetry/otel_completed.rs#L24); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::plugin::CollectedSpan` — struct; [source](../../components/contracts/src/telemetry/plugin.rs#L129).
- `drasi_contracts::telemetry::plugin::CompletedSpanProcessor` — trait; [source](../../components/contracts/src/telemetry/plugin.rs#L137).
- `drasi_contracts::telemetry::plugin::PluginTelemetry` — struct; [source](../../components/contracts/src/telemetry/plugin.rs#L56).
- `drasi_contracts::telemetry::plugin::PluginTelemetryBackend` — trait; [source](../../components/contracts/src/telemetry/plugin.rs#L12).
- `drasi_contracts::telemetry::query::QueryObservation` — trait; [source](../../components/contracts/src/telemetry/query.rs#L122).
- `drasi_contracts::telemetry::query::QueryObservationEvent` — enum; [source](../../components/contracts/src/telemetry/query.rs#L83).
- `drasi_contracts::telemetry::query::QueryObservationKind` — enum; [source](../../components/contracts/src/telemetry/query.rs#L16).
- `drasi_contracts::telemetry::query::QueryObservationOutcome` — enum; [source](../../components/contracts/src/telemetry/query.rs#L55).
- `drasi_contracts::telemetry::query::QueryObservationPhase` — enum; [source](../../components/contracts/src/telemetry/query.rs#L9).
- `drasi_contracts::telemetry::query::QueryObservationRequest` — struct; [source](../../components/contracts/src/telemetry/query.rs#L32).
- `drasi_contracts::telemetry::query::QueryObservationResult` — struct; [source](../../components/contracts/src/telemetry/query.rs#L62).
- `drasi_contracts::telemetry::records::<local@504>::Text` — struct; [source](../../components/contracts/src/telemetry/records.rs#L504).
- `drasi_contracts::telemetry::records::<local@521>::Sequence` — struct; [source](../../components/contracts/src/telemetry/records.rs#L521).
- `drasi_contracts::telemetry::records::CompletedSpan` — struct; [source](../../components/contracts/src/telemetry/records.rs#L131).
- `drasi_contracts::telemetry::records::PluginMetricHandle` — struct; [source](../../components/contracts/src/telemetry/records.rs#L260).
- `drasi_contracts::telemetry::records::PluginMetricRegistration` — struct; [source](../../components/contracts/src/telemetry/records.rs#L247).
- `drasi_contracts::telemetry::records::PluginMetricUpdate` — enum; [source](../../components/contracts/src/telemetry/records.rs#L263).
- `drasi_contracts::telemetry::records::PluginRootSampling` — enum; [source](../../components/contracts/src/telemetry/records.rs#L195).
- `drasi_contracts::telemetry::records::PluginTelemetryConfig` — struct; [source](../../components/contracts/src/telemetry/records.rs#L202).
- `drasi_contracts::telemetry::records::PluginTelemetryScope` — struct; [source](../../components/contracts/src/telemetry/records.rs#L224).
- `drasi_contracts::telemetry::records::RootSpanDecision` — struct; [source](../../components/contracts/src/telemetry/records.rs#L188).
- `drasi_contracts::telemetry::records::RootSpanRequest` — struct; [source](../../components/contracts/src/telemetry/records.rs#L174).
- `drasi_contracts::telemetry::records::TelemetryAttribute` — enum; [source](../../components/contracts/src/telemetry/records.rs#L96).
- `drasi_contracts::telemetry::records::TelemetryAttributes` — type alias; [source](../../components/contracts/src/telemetry/records.rs#L104).
- `drasi_contracts::telemetry::records::TelemetryLimits` — struct; [source](../../components/contracts/src/telemetry/records.rs#L22).
- `drasi_contracts::telemetry::records::TelemetryLogLevel` — enum; [source](../../components/contracts/src/telemetry/records.rs#L151).
- `drasi_contracts::telemetry::records::TelemetryLogRecord` — struct; [source](../../components/contracts/src/telemetry/records.rs#L160).
- `drasi_contracts::telemetry::records::TelemetryRecord` — trait; [source](../../components/contracts/src/telemetry/records.rs#L304).
- `drasi_contracts::telemetry::records::TelemetrySpanEvent` — struct; [source](../../components/contracts/src/telemetry/records.rs#L121).
- `drasi_contracts::telemetry::records::TelemetrySpanLink` — struct; [source](../../components/contracts/src/telemetry/records.rs#L113).
- `drasi_contracts::telemetry::records::TelemetrySpanStatus` — enum; [source](../../components/contracts/src/telemetry/records.rs#L106).
- `drasi_contracts::telemetry::records::TelemetrySubmission` — enum; [source](../../components/contracts/src/telemetry/records.rs#L71).
- `drasi_contracts::telemetry::registration::MetricRegistration` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L60).
- `drasi_contracts::telemetry::registration::MetricRegistrationGuard` — trait; [source](../../components/contracts/src/telemetry/registration.rs#L248).
- `drasi_contracts::telemetry::registration::MetricRegistrationState` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L285).
- `drasi_contracts::telemetry::registration::RegistrationLimits` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L14).
- `drasi_contracts::telemetry::registration::Registrations` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L279).
- `drasi_contracts::telemetry::registration::Schema` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L266).
- `drasi_contracts::telemetry::registration::Series` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L273).
- `drasi_contracts::telemetry::scoped_metrics::<local@34>::Disabled` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L34).
- `drasi_contracts::telemetry::scoped_metrics::GaugeOperation` — enum; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L350).
- `drasi_contracts::telemetry::scoped_metrics::Instrument` — enum; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L254).
- `drasi_contracts::telemetry::scoped_metrics::LocalMetricBinding` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L97).
- `drasi_contracts::telemetry::scoped_metrics::MetricOwner` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L299).
- `drasi_contracts::telemetry::scoped_metrics::Registrations` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L91).
- `drasi_contracts::telemetry::scoped_metrics::ScopedCounter` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L313).
- `drasi_contracts::telemetry::scoped_metrics::ScopedGauge` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L356).
- `drasi_contracts::telemetry::scoped_metrics::ScopedHistogram` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L396).
- `drasi_contracts::telemetry::scoped_metrics::ScopedMetricBackend` — trait; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L21).
- `drasi_contracts::telemetry::scoped_metrics::ScopedMetricEmitter` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L25).
- `drasi_contracts::telemetry::scoped_metrics::Series` — type alias; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L89).
- `drasi_contracts::workers::Observed` — struct; [source](../../components/contracts/src/workers.rs#L99).
- `drasi_contracts::workers::WorkerAlreadyOwned` — struct; [source](../../components/contracts/src/workers.rs#L139).
- `drasi_contracts::workers::WorkerCleanupError` — enum; [source](../../components/contracts/src/workers.rs#L323).
- `drasi_contracts::workers::WorkerCompletion` — enum; [source](../../components/contracts/src/workers.rs#L316).
- `drasi_contracts::workers::WorkerPanicObserver` — type alias; [source](../../components/contracts/src/workers.rs#L23).
- `drasi_contracts::workers::WorkerPanicScope` — struct; [source](../../components/contracts/src/workers.rs#L35).
- `drasi_contracts::workers::snapshot::SnapshotRun` — struct; [source](../../components/contracts/src/workers/snapshot.rs#L42).
- `drasi_contracts::workers::snapshot::SnapshotWorker` — struct; [source](../../components/contracts/src/workers/snapshot.rs#L24).
- `drasi_contracts::workers::stop::Shutdown` — enum; [source](../../components/contracts/src/workers/stop.rs#L10).
- `drasi_contracts::workers::stop::StopRequest` — struct; [source](../../components/contracts/src/workers/stop.rs#L64).
- `drasi_contracts::workers::stop::StopSignal` — struct; [source](../../components/contracts/src/workers/stop.rs#L30).
- `drasi_core::evaluation::context::ChangeContext` — struct; [source](../../core/src/evaluation/context.rs#L180).
- `drasi_core::evaluation::context::ExpressionEvaluationContext` — struct; [source](../../core/src/evaluation/context.rs#L45).
- `drasi_core::evaluation::context::SideEffects` — enum; [source](../../core/src/evaluation/context.rs#L37).
- `drasi_core::evaluation::expressions::ExpressionEvaluator` — struct; [source](../../core/src/evaluation/expressions/mod.rs#L45).
- `drasi_core::evaluation::expressions::LogicalOperator` — enum; [source](../../core/src/evaluation/expressions/mod.rs#L50).
- `drasi_core::evaluation::functions::AggregatingFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L85).
- `drasi_core::evaluation::functions::ContextMutatorFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L115).
- `drasi_core::evaluation::functions::Function` — enum; [source](../../core/src/evaluation/functions/mod.rs#L58).
- `drasi_core::evaluation::functions::FunctionRegistry` — struct; [source](../../core/src/evaluation/functions/mod.rs#L124).
- `drasi_core::evaluation::functions::LazyScalarFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L75).
- `drasi_core::evaluation::functions::ScalarFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L65).
- `drasi_core::evaluation::functions::aggregation::Accumulator` — enum; [source](../../core/src/evaluation/functions/aggregation/mod.rs#L65).
- `drasi_core::evaluation::functions::aggregation::RegisterAggregationFunctions` — trait; [source](../../core/src/evaluation/functions/aggregation/mod.rs#L42).
- `drasi_core::evaluation::functions::aggregation::avg::Avg` — struct; [source](../../core/src/evaluation/functions/aggregation/avg.rs#L32).
- `drasi_core::evaluation::functions::aggregation::collect::Collect` — struct; [source](../../core/src/evaluation/functions/aggregation/collect.rs#L28).
- `drasi_core::evaluation::functions::aggregation::count::Count` — struct; [source](../../core/src/evaluation/functions/aggregation/count.rs#L29).
- `drasi_core::evaluation::functions::aggregation::extremum::Extremum` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L37).
- `drasi_core::evaluation::functions::aggregation::extremum::Max` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L290).
- `drasi_core::evaluation::functions::aggregation::extremum::Min` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L284).
- `drasi_core::evaluation::functions::aggregation::last::AggregatingLast` — struct; [source](../../core/src/evaluation/functions/aggregation/last.rs#L27).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::LazySortedSet` — struct; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L35).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::SortedSetChangeLog` — type alias; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L33).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::SortedSetEntryCount` — struct; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L27).
- `drasi_core::evaluation::functions::aggregation::linear_gradient::LinearGradient` — struct; [source](../../core/src/evaluation/functions/aggregation/linear_gradient.rs#L31).
- `drasi_core::evaluation::functions::aggregation::sum::Sum` — struct; [source](../../core/src/evaluation/functions/aggregation/sum.rs#L33).
- `drasi_core::evaluation::functions::context_mutators::RetainHistory` — struct; [source](../../core/src/evaluation/functions/context_mutators.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::char_length::CharLength` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/char_length.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::coalesce::Coalesce` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/coalesce.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::head::Head` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/head.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::is_empty::IsEmpty` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/is_empty.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::last::CypherLast` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/last.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::null_if::NullIf` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/null_if.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::size::Size` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/size.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::timestamp::Timestamp` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/timestamp.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_boolean::ToBoolean` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_boolean.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_boolean::ToBooleanOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_boolean.rs#L56).
- `drasi_core::evaluation::functions::cypher_scalar::to_float::ToFloat` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_float.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_float::ToFloatOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_float.rs#L59).
- `drasi_core::evaluation::functions::cypher_scalar::to_integer::ToInteger` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_integer.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_integer::ToIntegerOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_integer.rs#L67).
- `drasi_core::evaluation::functions::drasi::max::DrasiMax` — struct; [source](../../core/src/evaluation/functions/drasi/max.rs#L22).
- `drasi_core::evaluation::functions::drasi::min::DrasiMin` — struct; [source](../../core/src/evaluation/functions/drasi/min.rs#L22).
- `drasi_core::evaluation::functions::drasi::stdevp::DrasiStdevP` — struct; [source](../../core/src/evaluation/functions/drasi/stdevp.rs#L22).
- `drasi_core::evaluation::functions::future::RegisterFutureFunctions` — trait; [source](../../core/src/evaluation/functions/future/mod.rs#L40).
- `drasi_core::evaluation::functions::future::awaiting::Awaiting` — struct; [source](../../core/src/evaluation/functions/future/awaiting.rs#L23).
- `drasi_core::evaluation::functions::future::future_element::FutureElement` — struct; [source](../../core/src/evaluation/functions/future/future_element.rs#L27).
- `drasi_core::evaluation::functions::future::previous_distinct_value::PreviousDistinctValue` — struct; [source](../../core/src/evaluation/functions/future/previous_distinct_value.rs#L32).
- `drasi_core::evaluation::functions::future::previous_value::PreviousValue` — struct; [source](../../core/src/evaluation/functions/future/previous_value.rs#L32).
- `drasi_core::evaluation::functions::future::sliding_window::SlidingWindow` — struct; [source](../../core/src/evaluation/functions/future/sliding_window.rs#L33).
- `drasi_core::evaluation::functions::future::state_codec::Result` — type alias; [source](../../core/src/evaluation/functions/future/state_codec.rs#L64).
- `drasi_core::evaluation::functions::future::state_codec::StateCodecError` — enum; [source](../../core/src/evaluation/functions/future/state_codec.rs#L45).
- `drasi_core::evaluation::functions::future::true_for::TrueFor` — struct; [source](../../core/src/evaluation/functions/future/true_for.rs#L32).
- `drasi_core::evaluation::functions::future::true_later::TrueLater` — struct; [source](../../core/src/evaluation/functions/future/true_later.rs#L27).
- `drasi_core::evaluation::functions::future::true_now_or_later::TrueNowOrLater` — struct; [source](../../core/src/evaluation/functions/future/true_now_or_later.rs#L27).
- `drasi_core::evaluation::functions::future::true_until::TrueUntil` — struct; [source](../../core/src/evaluation/functions/future/true_until.rs#L27).
- `drasi_core::evaluation::functions::list::distinct::Distinct` — struct; [source](../../core/src/evaluation/functions/list/distinct.rs#L23).
- `drasi_core::evaluation::functions::list::index_of::IndexOf` — struct; [source](../../core/src/evaluation/functions/list/index_of.rs#L22).
- `drasi_core::evaluation::functions::list::insert::Insert` — struct; [source](../../core/src/evaluation/functions/list/insert.rs#L22).
- `drasi_core::evaluation::functions::list::range::Range` — struct; [source](../../core/src/evaluation/functions/list/range.rs#L22).
- `drasi_core::evaluation::functions::list::reduce::Reduce` — struct; [source](../../core/src/evaluation/functions/list/reduce.rs#L26).
- `drasi_core::evaluation::functions::list::tail::Tail` — struct; [source](../../core/src/evaluation/functions/list/tail.rs#L22).
- `drasi_core::evaluation::functions::metadata::ChangeDateTime` — struct; [source](../../core/src/evaluation/functions/metadata.rs#L47).
- `drasi_core::evaluation::functions::metadata::ElementId` — struct; [source](../../core/src/evaluation/functions/metadata.rs#L24).
- `drasi_core::evaluation::functions::numeric::Ceil` — struct; [source](../../core/src/evaluation/functions/numeric/mod.rs#L30).
- `drasi_core::evaluation::functions::numeric::Floor` — struct; [source](../../core/src/evaluation/functions/numeric/mod.rs#L35).
- `drasi_core::evaluation::functions::numeric::abs::Abs` — struct; [source](../../core/src/evaluation/functions/numeric/abs.rs#L22).
- `drasi_core::evaluation::functions::numeric::numeric_round::Round` — struct; [source](../../core/src/evaluation/functions/numeric/numeric_round.rs#L26).
- `drasi_core::evaluation::functions::numeric::random::Rand` — struct; [source](../../core/src/evaluation/functions/numeric/random.rs#L23).
- `drasi_core::evaluation::functions::numeric::sign::Sign` — struct; [source](../../core/src/evaluation/functions/numeric/sign.rs#L22).
- `drasi_core::evaluation::functions::past::GetVersionByTimestamp` — struct; [source](../../core/src/evaluation/functions/past/mod.rs#L53).
- `drasi_core::evaluation::functions::past::GetVersionsByTimeRange` — struct; [source](../../core/src/evaluation/functions/past/mod.rs#L107).
- `drasi_core::evaluation::functions::past::RegisterPastFunctions` — trait; [source](../../core/src/evaluation/functions/past/mod.rs#L31).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::Between` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L164).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::DurationFunc` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L30).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InDays` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L746).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InMonths` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L599).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InSeconds` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L783).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Clock` — enum; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1085).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::ClockFunction` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1099).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::ClockResult` — enum; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1091).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Date` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L35).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::DateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L428).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::LocalDateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L161).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::LocalTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L99).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Time` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L288).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Truncate` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L841).
- `drasi_core::evaluation::functions::text::text::Left` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L159).
- `drasi_core::evaluation::functions::text::text::Ltrim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L88).
- `drasi_core::evaluation::functions::text::text::RandomUuid` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L508).
- `drasi_core::evaluation::functions::text::text::Replace` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L242).
- `drasi_core::evaluation::functions::text::text::Reverse` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L132).
- `drasi_core::evaluation::functions::text::text::Right` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L200).
- `drasi_core::evaluation::functions::text::text::Rtrim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L110).
- `drasi_core::evaluation::functions::text::text::Split` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L283).
- `drasi_core::evaluation::functions::text::text::Substring` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L342).
- `drasi_core::evaluation::functions::text::text::ToLower` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L44).
- `drasi_core::evaluation::functions::text::text::ToString` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L435).
- `drasi_core::evaluation::functions::text::text::ToStringOrNull` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L470).
- `drasi_core::evaluation::functions::text::text::ToUpper` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L22).
- `drasi_core::evaluation::functions::text::text::Trim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L66).
- `drasi_core::evaluation::functions::trigonometric::Cos` — struct; [source](../../core/src/evaluation/functions/trigonometric/mod.rs#L24).
- `drasi_core::evaluation::functions::trigonometric::Degrees` — struct; [source](../../core/src/evaluation/functions/trigonometric/mod.rs#L39).
- `drasi_core::evaluation::functions::trigonometric::Radians` — struct; [source](../../core/src/evaluation/functions/trigonometric/mod.rs#L44).
- `drasi_core::evaluation::functions::trigonometric::Sin` — struct; [source](../../core/src/evaluation/functions/trigonometric/mod.rs#L29).
- `drasi_core::evaluation::functions::trigonometric::Tan` — struct; [source](../../core/src/evaluation/functions/trigonometric/mod.rs#L34).
- `drasi_core::evaluation::functions::trigonometric::pi::Pi` — struct; [source](../../core/src/evaluation/functions/trigonometric/pi.rs#L23).
- `drasi_core::evaluation::instant_query_clock::InstantQueryClock` — struct; [source](../../core/src/evaluation/instant_query_clock.rs#L17).
- `drasi_core::evaluation::parts::QueryPartEvaluator` — struct; [source](../../core/src/evaluation/parts/mod.rs#L57).
- `drasi_core::graph::FutureResult` — struct; [source](../../core/src/graph/mod.rs#L59).
- `drasi_core::graph::QueryExecutionError` — enum; [source](../../core/src/graph/mod.rs#L64).
- `drasi_core::graph::Result` — type alias; [source](../../core/src/graph/mod.rs#L91).
- `drasi_core::graph::group_outbox::GroupOutbox` — struct; [source](../../core/src/graph/group_outbox.rs#L10).
- `drasi_core::graph::indexes::BundleCleanup` — trait; [source](../../core/src/graph/indexes.rs#L241).
- `drasi_core::graph::indexes::BundleResource` — struct; [source](../../core/src/graph/indexes.rs#L26).
- `drasi_core::graph::indexes::InMemoryIndexProvider` — struct; [source](../../core/src/graph/indexes.rs#L254).
- `drasi_core::graph::indexes::IndexBundle` — struct; [source](../../core/src/graph/indexes.rs#L58).
- `drasi_core::graph::indexes::IndexProvider` — trait; [source](../../core/src/graph/indexes.rs#L207).
- `drasi_core::graph::io_scope::BlockingFailures` — struct; [source](../../core/src/graph/io_scope.rs#L201).
- `drasi_core::graph::io_scope::BlockingScope` — struct; [source](../../core/src/graph/io_scope.rs#L68).
- `drasi_core::graph::io_scope::CleanupPass` — struct; [source](../../core/src/graph/io_scope.rs#L180).
- `drasi_core::graph::io_scope::Job` — type alias; [source](../../core/src/graph/io_scope.rs#L29).
- `drasi_core::graph::io_scope::ScopeError` — enum; [source](../../core/src/graph/io_scope.rs#L31).
- `drasi_core::graph::io_scope::Work` — struct; [source](../../core/src/graph/io_scope.rs#L37).
- `drasi_core::graph::observation::QueryObservation` — trait; [source](../../core/src/graph/observation.rs#L22).
- `drasi_core::graph::observation::QueryObserver` — trait; [source](../../core/src/graph/observation.rs#L12).
- `drasi_core::graph::observation::QueryOperation` — enum; [source](../../core/src/graph/observation.rs#L6).
- `drasi_core::graph::operation::PendingOperation` — struct; [source](../../core/src/graph/operation.rs#L26).
- `drasi_core::graph::operation::RetirementGate` — type alias; [source](../../core/src/graph/operation.rs#L393).
- `drasi_core::graph::operation::Transaction` — struct; [source](../../core/src/graph/operation.rs#L117).
- `drasi_core::graph::operation::TransactionRetirement` — struct; [source](../../core/src/graph/operation.rs#L401).
- `drasi_core::graph::query_adapter::QueryExecution` — struct; [source](../../core/src/graph/query_adapter.rs#L32).
- `drasi_core::graph::query_adapter::QueryInputBatch` — struct; [source](../../core/src/graph/query_adapter.rs#L44).
- `drasi_core::graph::query_adapter::ScheduledQueue` — struct; [source](../../core/src/graph/query_adapter.rs#L152).
- `drasi_core::graph::scoped_index::ScopedIndex` — struct; [source](../../core/src/graph/scoped_index.rs#L38).
- `drasi_core::graph::transaction::AtomicResultTransaction` — struct; [source](../../core/src/graph/transaction.rs#L59).
- `drasi_core::graph::transaction::TransactionDomain` — struct; [source](../../core/src/graph/transaction.rs#L19).
- `drasi_core::graph::transaction_group::ActiveOperation` — struct; [source](../../core/src/graph/transaction_group.rs#L389).
- `drasi_core::graph::transaction_group::Group` — struct; [source](../../core/src/graph/transaction_group.rs#L60).
- `drasi_core::graph::transaction_group::GroupSession` — struct; [source](../../core/src/graph/transaction_group.rs#L382).
- `drasi_core::graph::transaction_group::Members` — struct; [source](../../core/src/graph/transaction_group.rs#L52).
- `drasi_core::graph::transaction_group::RetirementGate` — type alias; [source](../../core/src/graph/transaction_group.rs#L58).
- `drasi_core::graph::transaction_group::TransactionGroup` — struct; [source](../../core/src/graph/transaction_group.rs#L103).
- `drasi_core::graph::transaction_group::TransactionGroupContext` — struct; [source](../../core/src/graph/transaction_group.rs#L211).
- `drasi_core::graph::transaction_group::TransactionGroupError` — enum; [source](../../core/src/graph/transaction_group.rs#L22).
- `drasi_core::graph::transaction_group::TransactionGroupMutation` — trait; [source](../../core/src/graph/transaction_group.rs#L195).
- `drasi_core::graph::transaction_group::TransactionGroupRetirement` — struct; [source](../../core/src/graph/transaction_group.rs#L117).
- `drasi_core::hashing::fnv::FnvHasher` — struct; [source](../../core/src/hashing/fnv.rs#L12).
- `drasi_core::hashing::fx::FxHasher` — struct; [source](../../core/src/hashing/fx.rs#L91).
- `drasi_core::hashing::fx::HashWord` — trait; [source](../../core/src/hashing/fx.rs#L28).
- `drasi_core::hashing::spooky::SpookyHasher` — struct; [source](../../core/src/hashing/spooky.rs#L372).
- `drasi_core::in_memory_index::in_memory_checkpoint_store::CheckpointEntry` — struct; [source](../../core/src/in_memory_index/in_memory_checkpoint_store.rs#L32).
- `drasi_core::in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore` — struct; [source](../../core/src/in_memory_index/in_memory_checkpoint_store.rs#L39).
- `drasi_core::in_memory_index::in_memory_element_index::ElementArchive` — struct; [source](../../core/src/in_memory_index/in_memory_element_index.rs#L669).
- `drasi_core::in_memory_index::in_memory_element_index::InMemoryElementIndex` — struct; [source](../../core/src/in_memory_index/in_memory_element_index.rs#L38).
- `drasi_core::in_memory_index::in_memory_future_queue::FutureQueueState` — struct; [source](../../core/src/in_memory_index/in_memory_future_queue.rs#L26).
- `drasi_core::in_memory_index::in_memory_future_queue::InMemoryFutureQueue` — struct; [source](../../core/src/in_memory_index/in_memory_future_queue.rs#L34).
- `drasi_core::in_memory_index::in_memory_live_results_writer::InMemoryLiveResultsWriter` — struct; [source](../../core/src/in_memory_index/in_memory_live_results_writer.rs#L28).
- `drasi_core::in_memory_index::in_memory_outbox_writer::InMemoryOutboxWriter` — struct; [source](../../core/src/in_memory_index/in_memory_outbox_writer.rs#L27).
- `drasi_core::in_memory_index::in_memory_result_index::InMemoryResultIndex` — struct; [source](../../core/src/in_memory_index/in_memory_result_index.rs#L35).
- `drasi_core::index_cache::cached_element_index::CachedElementIndex` — struct; [source](../../core/src/index_cache/cached_element_index.rs#L29).
- `drasi_core::index_cache::cached_result_index::CachedResultIndex` — struct; [source](../../core/src/index_cache/cached_result_index.rs#L35).
- `drasi_core::index_cache::lru::SafeLru` — struct; [source](../../core/src/index_cache/lru.rs#L25).
- `drasi_core::index_cache::shadowed_future_queue::HeadItemShadow` — enum; [source](../../core/src/index_cache/shadowed_future_queue.rs#L25).
- `drasi_core::index_cache::shadowed_future_queue::ShadowedFutureQueue` — struct; [source](../../core/src/index_cache/shadowed_future_queue.rs#L30).
- `drasi_core::interface::QueryBuilderError` — enum; [source](../../core/src/interface/mod.rs#L44).
- `drasi_core::interface::index_backend::CreatedIndexes` — struct; [source](../../core/src/interface/index_backend.rs#L36).
- `drasi_core::interface::index_backend::IndexBackendPlugin` — trait; [source](../../core/src/interface/index_backend.rs#L80).
- `drasi_core::interface::query_clock::QueryClock` — trait; [source](../../core/src/interface/query_clock.rs#L17).
- `drasi_core::middleware::MiddlewareContainer` — struct; [source](../../core/src/middleware/mod.rs#L63).
- `drasi_core::middleware::MiddlewareTypeRegistry` — struct; [source](../../core/src/middleware/mod.rs#L25).
- `drasi_core::middleware::SourceMiddlewarePipeline` — struct; [source](../../core/src/middleware/mod.rs#L93).
- `drasi_core::middleware::SourceMiddlewarePipelineCollection` — struct; [source](../../core/src/middleware/mod.rs#L153).
- `drasi_core::middleware::SourcePipelineKey` — enum; [source](../../core/src/middleware/mod.rs#L147).
- `drasi_core::path_solver::MatchPathSolver` — struct; [source](../../core/src/path_solver/mod.rs#L58).
- `drasi_core::path_solver::MatchSolveContext` — struct; [source](../../core/src/path_solver/mod.rs#L41).
- `drasi_core::path_solver::SolutionStreamCommand` — enum; [source](../../core/src/path_solver/mod.rs#L130).
- `drasi_core::path_solver::SolveDirection` — enum; [source](../../core/src/path_solver/mod.rs#L53).
- `drasi_core::path_solver::solution::MatchPathSolution` — struct; [source](../../core/src/path_solver/solution.rs#L34).
- `drasi_core::path_solver::solution::SolutionSignature` — type alias; [source](../../core/src/path_solver/solution.rs#L32).
- `drasi_core::query::auto_future_queue_consumer::AutoFutureQueueConsumer` — struct; [source](../../core/src/query/auto_future_queue_consumer.rs#L27).
- `drasi_core::query::continuous_query::ContinuousQuery` — struct; [source](../../core/src/query/continuous_query.rs#L41).
- `drasi_core::query::continuous_query::DueFutureResult` — struct; [source](../../core/src/query/continuous_query.rs#L36).
- `drasi_core::query::evaluator::CollapsedAggregationResults` — struct; [source](../../core/src/query/evaluator.rs#L890).
- `drasi_core::query::evaluator::MutationAdmission` — enum; [source](../../core/src/query/evaluator.rs#L62).
- `drasi_core::query::evaluator::QueryEvaluator` — struct; [source](../../core/src/query/evaluator.rs#L47).
- `drasi_core::query::evaluator::SolutionChangesResult` — struct; [source](../../core/src/query/evaluator.rs#L870).
- `drasi_core::query::evaluator::TombstoneUpdate` — enum; [source](../../core/src/query/evaluator.rs#L70).
- `drasi_core::query::query_builder::QueryBuilder` — struct; [source](../../core/src/query/query_builder.rs#L45).
- `drasi_core::query::transaction_projection::Delta` — enum; [source](../../core/src/query/transaction_projection.rs#L32).
- `drasi_core::query::transaction_projection::TransactionResultError` — enum; [source](../../core/src/query/transaction_projection.rs#L21).
- `drasi_core_types::component_identity::ComponentId` — struct; [source](../../core-types/src/component_identity.rs#L33).
- `drasi_core_types::component_identity::ComponentIdentityError` — enum; [source](../../core-types/src/component_identity.rs#L10).
- `drasi_core_types::component_identity::ComponentName` — struct; [source](../../core-types/src/component_identity.rs#L137).
- `drasi_core_types::component_identity::StreamId` — struct; [source](../../core-types/src/component_identity.rs#L193).
- `drasi_core_types::data_value::DataExpression` — enum; [source](../../core-types/src/data_value.rs#L238).
- `drasi_core_types::data_value::DataLiteral` — enum; [source](../../core-types/src/data_value.rs#L278).
- `drasi_core_types::data_value::DataUnary` — enum; [source](../../core-types/src/data_value.rs#L263).
- `drasi_core_types::data_value::DataValue` — enum; [source](../../core-types/src/data_value.rs#L59).
- `drasi_core_types::data_value::DataValueError` — enum; [source](../../core-types/src/data_value.rs#L40).
- `drasi_core_types::evaluation::EvaluationError` — enum; [source](../../core-types/src/evaluation/mod.rs#L18).
- `drasi_core_types::evaluation::FunctionError` — struct; [source](../../core-types/src/evaluation/mod.rs#L54).
- `drasi_core_types::evaluation::FunctionEvaluationError` — enum; [source](../../core-types/src/evaluation/mod.rs#L112).
- `drasi_core_types::evaluation::variable_value::ListRange` — struct; [source](../../core-types/src/evaluation/variable_value/mod.rs#L87).
- `drasi_core_types::evaluation::variable_value::RangeBound` — enum; [source](../../core-types/src/evaluation/variable_value/mod.rs#L99).
- `drasi_core_types::evaluation::variable_value::VariableValue` — enum; [source](../../core-types/src/evaluation/variable_value/mod.rs#L33).
- `drasi_core_types::evaluation::variable_value::duration::Duration` — struct; [source](../../core-types/src/evaluation/variable_value/duration.rs#L20).
- `drasi_core_types::evaluation::variable_value::float::<local@202>::NumberVisitor` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L202).
- `drasi_core_types::evaluation::variable_value::float::Float` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Index` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Type` — struct; [source](../../core-types/src/evaluation/variable_value/index.rs#L132).
- `drasi_core_types::evaluation::variable_value::index::private::Sealed` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L125).
- `drasi_core_types::evaluation::variable_value::integer::<local@240>::NumberVisitor` — struct; [source](../../core-types/src/evaluation/variable_value/integer.rs#L240).
- `drasi_core_types::evaluation::variable_value::integer::Integer` — struct; [source](../../core-types/src/evaluation/variable_value/integer.rs#L22).
- `drasi_core_types::evaluation::variable_value::integer::N` — enum; [source](../../core-types/src/evaluation/variable_value/integer.rs#L27).
- `drasi_core_types::evaluation::variable_value::zoned_datetime::ZonedDateTime` — struct; [source](../../core-types/src/evaluation/variable_value/zoned_datetime.rs#L25).
- `drasi_core_types::evaluation::variable_value::zoned_time::ZonedTime` — struct; [source](../../core-types/src/evaluation/variable_value/zoned_time.rs#L19).
- `drasi_core_types::interface::IndexError` — enum; [source](../../core-types/src/interface/mod.rs#L42).
- `drasi_core_types::interface::checkpoint::SourceCheckpoint` — struct; [source](../../core-types/src/interface/checkpoint.rs#L6).
- `drasi_core_types::interface::checkpoint_store::CheckpointStore` — trait; [source](../../core-types/src/interface/checkpoint_store.rs#L37).
- `drasi_core_types::interface::durability::DurabilityRequirementError` — struct; [source](../../core-types/src/interface/durability.rs#L114).
- `drasi_core_types::interface::durability::FailureMode` — enum; [source](../../core-types/src/interface/durability.rs#L15).
- `drasi_core_types::interface::durability::FailureSurvival` — enum; [source](../../core-types/src/interface/durability.rs#L26).
- `drasi_core_types::interface::durability::StorageDurability` — struct; [source](../../core-types/src/interface/durability.rs#L46).
- `drasi_core_types::interface::element_index::ElementArchiveIndex` — trait; [source](../../core-types/src/interface/element_index.rs#L96).
- `drasi_core_types::interface::element_index::ElementIndex` — trait; [source](../../core-types/src/interface/element_index.rs#L58).
- `drasi_core_types::interface::element_index::ElementResult` — type alias; [source](../../core-types/src/interface/element_index.rs#L25).
- `drasi_core_types::interface::element_index::ElementStream` — type alias; [source](../../core-types/src/interface/element_index.rs#L26).
- `drasi_core_types::interface::element_index::IndexJoin` — struct; [source](../../core-types/src/interface/element_index.rs#L28).
- `drasi_core_types::interface::element_index::IndexJoinsByLabel` — type alias; [source](../../core-types/src/interface/element_index.rs#L35).
- `drasi_core_types::interface::future_queue::FutureQueue` — trait; [source](../../core-types/src/interface/future_queue.rs#L29).
- `drasi_core_types::interface::future_queue::FutureQueueConsumer` — trait; [source](../../core-types/src/interface/future_queue.rs#L54).
- `drasi_core_types::interface::future_queue::PushType` — enum; [source](../../core-types/src/interface/future_queue.rs#L22).
- `drasi_core_types::interface::future_reference::FutureElementRef` — struct; [source](../../core-types/src/interface/future_reference.rs#L7).
- `drasi_core_types::interface::index_set::IndexSet` — struct; [source](../../core-types/src/interface/index_set.rs#L8).
- `drasi_core_types::interface::live_results_writer::LiveResultsWriter` — trait; [source](../../core-types/src/interface/live_results_writer.rs#L43).
- `drasi_core_types::interface::live_results_writer::RowMutation` — struct; [source](../../core-types/src/interface/live_results_writer.rs#L34).
- `drasi_core_types::interface::middleware_error::MiddlewareError` — enum; [source](../../core-types/src/interface/middleware_error.rs#L7).
- `drasi_core_types::interface::middleware_error::MiddlewareSetupError` — enum; [source](../../core-types/src/interface/middleware_error.rs#L22).
- `drasi_core_types::interface::outbox_writer::OutboxPageLimits` — struct; [source](../../core-types/src/interface/outbox_writer.rs#L39).
- `drasi_core_types::interface::outbox_writer::OutboxWriter` — trait; [source](../../core-types/src/interface/outbox_writer.rs#L67).
- `drasi_core_types::interface::result_index::AccumulatorIndex` — trait; [source](../../core-types/src/interface/result_index.rs#L58).
- `drasi_core_types::interface::result_index::LazySortedSetStore` — trait; [source](../../core-types/src/interface/result_index.rs#L74).
- `drasi_core_types::interface::result_index::ResultIndex` — trait; [source](../../core-types/src/interface/result_index.rs#L56).
- `drasi_core_types::interface::result_index::ResultKey` — enum; [source](../../core-types/src/interface/result_index.rs#L133).
- `drasi_core_types::interface::result_index::ResultKeyImage` — enum; [source](../../core-types/src/interface/result_index.rs#L140).
- `drasi_core_types::interface::result_index::ResultOwner` — enum; [source](../../core-types/src/interface/result_index.rs#L122).
- `drasi_core_types::interface::result_index::ResultSequence` — struct; [source](../../core-types/src/interface/result_index.rs#L94).
- `drasi_core_types::interface::result_index::ResultSequenceCounter` — trait; [source](../../core-types/src/interface/result_index.rs#L109).
- `drasi_core_types::interface::result_index::ValueAccumulator` — enum; [source](../../core-types/src/interface/result_index.rs#L28).
- `drasi_core_types::interface::session_control::NoOpSessionControl` — struct; [source](../../core-types/src/interface/session_control.rs#L41).
- `drasi_core_types::interface::session_control::SessionControl` — trait; [source](../../core-types/src/interface/session_control.rs#L21).
- `drasi_core_types::interface::session_control::SessionGuard` — struct; [source](../../core-types/src/interface/session_control.rs#L62).
- `drasi_core_types::interface::source_middleware::SourceMiddleware` — trait; [source](../../core-types/src/interface/source_middleware.rs#L23).
- `drasi_core_types::interface::source_middleware::SourceMiddlewareFactory` — trait; [source](../../core-types/src/interface/source_middleware.rs#L32).
- `drasi_core_types::models::ConversionError` — struct; [source](../../core-types/src/models/mod.rs#L38).
- `drasi_core_types::models::QueryConfig` — struct; [source](../../core-types/src/models/mod.rs#L128).
- `drasi_core_types::models::QueryJoin` — struct; [source](../../core-types/src/models/mod.rs#L66).
- `drasi_core_types::models::QueryJoinKey` — struct; [source](../../core-types/src/models/mod.rs#L60).
- `drasi_core_types::models::QuerySourceElement` — struct; [source](../../core-types/src/models/mod.rs#L47).
- `drasi_core_types::models::QuerySources` — struct; [source](../../core-types/src/models/mod.rs#L136).
- `drasi_core_types::models::QuerySubscription` — struct; [source](../../core-types/src/models/mod.rs#L52).
- `drasi_core_types::models::SourceMiddlewareConfig` — struct; [source](../../core-types/src/models/mod.rs#L143).
- `drasi_core_types::models::change_ordering::ChangeOrdering` — enum; [source](../../core-types/src/models/change_ordering.rs#L17).
- `drasi_core_types::models::element::Element` — enum; [source](../../core-types/src/models/element.rs#L120).
- `drasi_core_types::models::element::ElementMetadata` — struct; [source](../../core-types/src/models/element.rs#L99).
- `drasi_core_types::models::element::ElementReference` — struct; [source](../../core-types/src/models/element.rs#L27).
- `drasi_core_types::models::element::ElementTimestamp` — type alias; [source](../../core-types/src/models/element.rs#L49).
- `drasi_core_types::models::element_value::ElementPropertyMap` — struct; [source](../../core-types/src/models/element_value.rs#L407).
- `drasi_core_types::models::element_value::ElementValue` — enum; [source](../../core-types/src/models/element_value.rs#L34).
- `drasi_core_types::models::element_value::TypedElementValue` — struct; [source](../../core-types/src/models/element_value.rs#L101).
- `drasi_core_types::models::element_value::float_image::<local@152>::Bits` — struct; [source](../../core-types/src/models/element_value.rs#L152).
- `drasi_core_types::models::element_value::float_image::<local@168>::Image` — enum; [source](../../core-types/src/models/element_value.rs#L168).
- `drasi_core_types::models::source_change::SourceChange` — enum; [source](../../core-types/src/models/source_change.rs#L24).
- `drasi_core_types::models::source_change::SourceChangeError` — enum; [source](../../core-types/src/models/source_change.rs#L53).
- `drasi_core_types::models::timestamp_range::TimestampBound` — enum; [source](../../core-types/src/models/timestamp_range.rs#L23).
- `drasi_core_types::models::timestamp_range::TimestampRange` — struct; [source](../../core-types/src/models/timestamp_range.rs#L17).
- `drasi_core_types::profiling::ProfilingMetadata` — struct; [source](../../core-types/src/profiling.rs#L22).
- `drasi_core_types::query::QueryPartEvaluationContext` — enum; [source](../../core-types/src/query.rs#L11).
- `drasi_core_types::query::QueryVariables` — type alias; [source](../../core-types/src/query.rs#L9).
- `drasi_core_types::query::match_path::MatchPath` — struct; [source](../../core-types/src/query/match_path.rs#L24).
- `drasi_core_types::query::match_path::MatchPathSlot` — struct; [source](../../core-types/src/query/match_path.rs#L162).
- `drasi_core_types::query::match_path::SlotElementSpec` — struct; [source](../../core-types/src/query/match_path.rs#L171).
- `drasi_core_types::schema::GraphNodeSchema` — struct; [source](../../core-types/src/schema.rs#L200).
- `drasi_core_types::schema::GraphRelationSchema` — struct; [source](../../core-types/src/schema.rs#L212).
- `drasi_core_types::schema::GraphSchema` — struct; [source](../../core-types/src/schema.rs#L126).
- `drasi_core_types::schema::NodeSchema` — struct; [source](../../core-types/src/schema.rs#L52).
- `drasi_core_types::schema::PropertySchema` — struct; [source](../../core-types/src/schema.rs#L93).
- `drasi_core_types::schema::PropertyType` — enum; [source](../../core-types/src/schema.rs#L114).
- `drasi_core_types::schema::RelationSchema` — struct; [source](../../core-types/src/schema.rs#L69).
- `drasi_core_types::schema::SourceSchema` — struct; [source](../../core-types/src/schema.rs#L31).
- `drasi_core_types::storage_identity::CheckpointKey` — enum; [source](../../core-types/src/storage_identity.rs#L182).
- `drasi_core_types::storage_identity::OutputPartition` — enum; [source](../../core-types/src/storage_identity.rs#L104).
- `drasi_core_types::storage_identity::StorageScope` — struct; [source](../../core-types/src/storage_identity.rs#L11).
- `drasi_core_types::storage_identity::StorePartition` — enum; [source](../../core-types/src/storage_identity.rs#L49).
- `drasi_core_types::sync::MutexExt` — trait; [source](../../core-types/src/sync.rs#L31).
- `drasi_core_types::sync::Poisoned` — struct; [source](../../core-types/src/sync.rs#L22).
- `drasi_core_types::sync::RwLockExt` — trait; [source](../../core-types/src/sync.rs#L52).
- `drasi_lib::application::bootstrap::ApplicationBootstrapProvider` — struct; [source](../../lib/src/application/bootstrap.rs#L25).
- `drasi_lib::application::bootstrap::ApplicationBootstrapProviderBuilder` — struct; [source](../../lib/src/application/bootstrap.rs#L84).
- `drasi_lib::application::handle::ApplicationSourceHandle` — struct; [source](../../lib/src/application/handle.rs#L27).
- `drasi_lib::application::property_builder::PropertyMapBuilder` — struct; [source](../../lib/src/application/property_builder.rs#L18).
- `drasi_lib::application::reaction::ApplicationReaction` — struct; [source](../../lib/src/application/reaction.rs#L68).
- `drasi_lib::application::reaction::ApplicationReactionError` — enum; [source](../../lib/src/application/reaction.rs#L27).
- `drasi_lib::application::reaction::Callback` — struct; [source](../../lib/src/application/reaction.rs#L55).
- `drasi_lib::application::reaction::Delivery` — enum; [source](../../lib/src/application/reaction.rs#L61).
- `drasi_lib::application::reaction::State` — enum; [source](../../lib/src/application/reaction.rs#L48).
- `drasi_lib::application::source::ApplicationSource` — struct; [source](../../lib/src/application/source.rs#L21).
- `drasi_lib::application::source::ChannelInput` — struct; [source](../../lib/src/application/source.rs#L41).
- `drasi_lib::application::source::Input` — enum; [source](../../lib/src/application/source.rs#L36).
- `drasi_lib::builder::DrasiLibBuilder` — struct; [source](../../lib/src/builder.rs#L78).
- `drasi_lib::builder::Query` — struct; [source](../../lib/src/builder.rs#L575).
- `drasi_lib::component_events::ComponentEvent` — struct; [source](../../lib/src/component_events.rs#L149).
- `drasi_lib::component_events::ComponentEventBroadcastReceiver` — type alias; [source](../../lib/src/component_events.rs#L163).
- `drasi_lib::component_events::ComponentEventBroadcastSender` — type alias; [source](../../lib/src/component_events.rs#L162).
- `drasi_lib::component_events::ComponentStatus` — enum; [source](../../lib/src/component_events.rs#L11).
- `drasi_lib::component_graph::graph::ComponentGraphView` — struct; [source](../../lib/src/component_graph/graph.rs#L26).
- `drasi_lib::component_graph::node::ComponentNode` — struct; [source](../../lib/src/component_graph/node.rs#L73).
- `drasi_lib::component_graph::node::GraphEdge` — struct; [source](../../lib/src/component_graph/node.rs#L112).
- `drasi_lib::component_graph::node::GraphSnapshot` — struct; [source](../../lib/src/component_graph/node.rs#L98).
- `drasi_lib::component_graph::node::RelationshipKind` — enum; [source](../../lib/src/component_graph/node.rs#L25).
- `drasi_lib::config::input::<local@149>::Input` — enum; [source](../../lib/src/config/input.rs#L149).
- `drasi_lib::config::input::ExpandedInput` — struct; [source](../../lib/src/config/input.rs#L100).
- `drasi_lib::config::input::QueryInputConfig` — struct; [source](../../lib/src/config/input.rs#L9).
- `drasi_lib::config::recovery::RecoveryPolicy` — enum; [source](../../lib/src/config/recovery.rs#L23).
- `drasi_lib::config::runtime::ComponentListEntry` — struct; [source](../../lib/src/config/runtime.rs#L24).
- `drasi_lib::config::runtime::QueryRuntime` — struct; [source](../../lib/src/config/runtime.rs#L85).
- `drasi_lib::config::runtime::ReactionRuntime` — struct; [source](../../lib/src/config/runtime.rs#L139).
- `drasi_lib::config::runtime::RuntimeConfig` — struct; [source](../../lib/src/config/runtime.rs#L209).
- `drasi_lib::config::runtime::SourceRuntime` — struct; [source](../../lib/src/config/runtime.rs#L32).
- `drasi_lib::config::schema::AssignedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L486).
- `drasi_lib::config::schema::DispatchMode` — enum; [source](../../lib/src/config/schema.rs#L28).
- `drasi_lib::config::schema::DrasiLibConfig` — struct; [source](../../lib/src/config/schema.rs#L155).
- `drasi_lib::config::schema::QueryConfig` — struct; [source](../../lib/src/config/schema.rs#L468).
- `drasi_lib::config::schema::QueryLanguage` — enum; [source](../../lib/src/config/schema.rs#L105).
- `drasi_lib::config::schema::QuerySettings` — struct; [source](../../lib/src/config/schema.rs#L502).
- `drasi_lib::config::schema::ResolvedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L513).
- `drasi_lib::config::snapshot::ComponentConfigurationUnavailable` — struct; [source](../../lib/src/config/snapshot.rs#L39).
- `drasi_lib::config::snapshot::ConfigurationSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L51).
- `drasi_lib::config::snapshot::QueryConfigurationSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L110).
- `drasi_lib::config::snapshot::ReactionSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L126).
- `drasi_lib::config::snapshot::SourceSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L88).
- `drasi_lib::error::ComponentNotFoundError` — struct; [source](../../lib/src/error.rs#L113).
- `drasi_lib::error::DependencyStoppedError` — struct; [source](../../lib/src/error.rs#L132).
- `drasi_lib::error::DrasiError` — enum; [source](../../lib/src/error.rs#L142).
- `drasi_lib::error::OperationSubject` — enum; [source](../../lib/src/error.rs#L76).
- `drasi_lib::error::PartialStartError` — struct; [source](../../lib/src/error.rs#L100).
- `drasi_lib::error::Result` — type alias; [source](../../lib/src/error.rs#L391).
- `drasi_lib::error::RetainedError` — struct; [source](../../lib/src/error.rs#L397).
- `drasi_lib::graph::bootstrap_ports::BindingReceiver` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L51).
- `drasi_lib::graph::bootstrap_ports::BootstrapInputEdge` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L24).
- `drasi_lib::graph::bootstrap_ports::BootstrapOutputEdge` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L36).
- `drasi_lib::graph::bootstrap_ports::BootstrapPorts` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L157).
- `drasi_lib::graph::bootstrap_ports::BoundInput` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L122).
- `drasi_lib::graph::bootstrap_ports::BoundOutput` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L133).
- `drasi_lib::graph::bootstrap_ports::ReadLifetime` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L87).
- `drasi_lib::graph::bootstrap_ports::ReadProgress` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L45).
- `drasi_lib::graph::bootstrap_ports::SharedReceiver` — type alias; [source](../../lib/src/graph/bootstrap_ports.rs#L55).
- `drasi_lib::graph::bootstrap_ports::StateDelivery` — enum; [source](../../lib/src/graph/bootstrap_ports.rs#L141).
- `drasi_lib::graph::bootstrap_ports::Table` — struct; [source](../../lib/src/graph/bootstrap_ports.rs#L150).
- `drasi_lib::graph::bootstrap_window::Held` — struct; [source](../../lib/src/graph/bootstrap_window.rs#L37).
- `drasi_lib::graph::bootstrap_window::Phase` — enum; [source](../../lib/src/graph/bootstrap_window.rs#L21).
- `drasi_lib::graph::bootstrap_window::Receiver` — struct; [source](../../lib/src/graph/bootstrap_window.rs#L240).
- `drasi_lib::graph::bootstrap_window::Sender` — struct; [source](../../lib/src/graph/bootstrap_window.rs#L210).
- `drasi_lib::graph::bootstrap_window::Window` — struct; [source](../../lib/src/graph/bootstrap_window.rs#L44).
- `drasi_lib::graph::bootstrap_window::WindowGap` — struct; [source](../../lib/src/graph/bootstrap_window.rs#L29).
- `drasi_lib::graph::bounded_pipe::<local@67>::ObservedControl` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L67).
- `drasi_lib::graph::bounded_pipe::BoundedPipe` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L496).
- `drasi_lib::graph::bounded_pipe::BoundedPipeConfig` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L197).
- `drasi_lib::graph::bounded_pipe::ByteBoundedPipeConfig` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L228).
- `drasi_lib::graph::bounded_pipe::ByteBudget` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L312).
- `drasi_lib::graph::bounded_pipe::ByteEnvelope` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L317).
- `drasi_lib::graph::bounded_pipe::Closure` — enum; [source](../../lib/src/graph/bounded_pipe.rs#L359).
- `drasi_lib::graph::bounded_pipe::Control` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L366).
- `drasi_lib::graph::bounded_pipe::PipeControl` — trait; [source](../../lib/src/graph/bounded_pipe.rs#L33).
- `drasi_lib::graph::bounded_pipe::PipeProvider` — trait; [source](../../lib/src/graph/bounded_pipe.rs#L106).
- `drasi_lib::graph::bounded_pipe::ProvidedPipe` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L56).
- `drasi_lib::graph::bounded_pipe::Queue` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L511).
- `drasi_lib::graph::bounded_pipe::QueuedEnvelope` — trait; [source](../../lib/src/graph/bounded_pipe.rs#L278).
- `drasi_lib::graph::bounded_pipe::Receiver` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L445).
- `drasi_lib::graph::bounded_pipe::Sender` — struct; [source](../../lib/src/graph/bounded_pipe.rs#L398).
- `drasi_lib::graph::broadcast_pipe::BroadcastLagPolicy` — enum; [source](../../lib/src/graph/broadcast_pipe.rs#L30).
- `drasi_lib::graph::broadcast_pipe::BroadcastPipe` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L205).
- `drasi_lib::graph::broadcast_pipe::BroadcastPipeConfig` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L39).
- `drasi_lib::graph::broadcast_pipe::Queue` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L70).
- `drasi_lib::graph::broadcast_pipe::Receiver` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L165).
- `drasi_lib::graph::broadcast_pipe::Sender` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L133).
- `drasi_lib::graph::broadcast_pipe::Shared` — struct; [source](../../lib/src/graph/broadcast_pipe.rs#L77).
- `drasi_lib::graph::component::BootstrapProvider` — trait; [source](../../lib/src/graph/component.rs#L218).
- `drasi_lib::graph::component::Component` — trait; [source](../../lib/src/graph/component.rs#L41).
- `drasi_lib::graph::component::ComponentManagement` — trait; [source](../../lib/src/graph/component.rs#L184).
- `drasi_lib::graph::component::ComponentUpdateDirective` — struct; [source](../../lib/src/graph/component.rs#L30).
- `drasi_lib::graph::component::EnvelopeReaction` — trait; [source](../../lib/src/graph/component.rs#L320).
- `drasi_lib::graph::component::EnvelopeSource` — trait; [source](../../lib/src/graph/component.rs#L224).
- `drasi_lib::graph::component::ObserverDelivery` — trait; [source](../../lib/src/graph/component.rs#L380).
- `drasi_lib::graph::component::Service` — trait; [source](../../lib/src/graph/component.rs#L210).
- `drasi_lib::graph::component::Transformer` — trait; [source](../../lib/src/graph/component.rs#L250).
- `drasi_lib::graph::component::WorkerFailures` — trait; [source](../../lib/src/graph/component.rs#L366).
- `drasi_lib::graph::component_state::Backend` — enum; [source](../../lib/src/graph/component_state.rs#L172).
- `drasi_lib::graph::component_state::ComponentState` — struct; [source](../../lib/src/graph/component_state.rs#L180).
- `drasi_lib::graph::component_state::Directory` — struct; [source](../../lib/src/graph/component_state.rs#L34).
- `drasi_lib::graph::components::ComponentBatch` — struct; [source](../../lib/src/graph/components.rs#L12).
- `drasi_lib::graph::components::ComponentBatchBuilder` — struct; [source](../../lib/src/graph/components.rs#L39).
- `drasi_lib::graph::components::ComponentBatchDeclaration` — type alias; [source](../../lib/src/graph/components.rs#L9).
- `drasi_lib::graph::composite_bootstrap::CompositeBootstrapProvider` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L193).
- `drasi_lib::graph::composite_bootstrap::Control` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L188).
- `drasi_lib::graph::composite_bootstrap::Cursor` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L540).
- `drasi_lib::graph::composite_bootstrap::Lifecycle` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L181).
- `drasi_lib::graph::composite_bootstrap::Member` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L42).
- `drasi_lib::graph::composite_bootstrap::MemberState` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L48).
- `drasi_lib::graph::composite_bootstrap::NamespacedState` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L125).
- `drasi_lib::graph::composite_bootstrap::Operation` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L169).
- `drasi_lib::graph::composite_bootstrap::Retirement` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L796).
- `drasi_lib::graph::composite_bootstrap::Run` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L150).
- `drasi_lib::graph::composite_bootstrap::SnapshotStream` — type alias; [source](../../lib/src/graph/composite_bootstrap.rs#L40).
- `drasi_lib::graph::composite_bootstrap::StateRecord` — struct; [source](../../lib/src/graph/composite_bootstrap.rs#L55).
- `drasi_lib::graph::composite_bootstrap::StateScope` — enum; [source](../../lib/src/graph/composite_bootstrap.rs#L110).
- `drasi_lib::graph::consumer_recovery::CheckpointRecord` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L215).
- `drasi_lib::graph::consumer_recovery::CheckpointedReaction` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L971).
- `drasi_lib::graph::consumer_recovery::ConsumerCheckpoint` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L65).
- `drasi_lib::graph::consumer_recovery::ConsumerRecoveryAction` — enum; [source](../../lib/src/graph/consumer_recovery.rs#L440).
- `drasi_lib::graph::consumer_recovery::ConsumerRecoveryDecision` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L447).
- `drasi_lib::graph::consumer_recovery::ConsumerRecoveryError` — enum; [source](../../lib/src/graph/consumer_recovery.rs#L74).
- `drasi_lib::graph::consumer_recovery::ConsumerRecoveryPolicy` — enum; [source](../../lib/src/graph/consumer_recovery.rs#L433).
- `drasi_lib::graph::consumer_recovery::DeliveryProgressResource` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L430).
- `drasi_lib::graph::consumer_recovery::DeliveryProgressStore` — trait; [source](../../lib/src/graph/consumer_recovery.rs#L35).
- `drasi_lib::graph::consumer_recovery::IndexDeliveryProgress` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L222).
- `drasi_lib::graph::consumer_recovery::MemoryDeliveryProgress` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L158).
- `drasi_lib::graph::consumer_recovery::QueryReplayFactory` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L1308).
- `drasi_lib::graph::consumer_recovery::QueryReplayTransformer` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L543).
- `drasi_lib::graph::consumer_recovery::QueryResultsResource` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L431).
- `drasi_lib::graph::consumer_recovery::ReplayWakeup` — struct; [source](../../lib/src/graph/consumer_recovery.rs#L510).
- `drasi_lib::graph::control::ComponentControl` — struct; [source](../../lib/src/graph/control.rs#L134).
- `drasi_lib::graph::control::ControlDirection` — enum; [source](../../lib/src/graph/control.rs#L55).
- `drasi_lib::graph::control::ControlError` — enum; [source](../../lib/src/graph/control.rs#L104).
- `drasi_lib::graph::control::ControlHandler` — trait; [source](../../lib/src/graph/control.rs#L332).
- `drasi_lib::graph::control::ControlNotification` — enum; [source](../../lib/src/graph/control.rs#L62).
- `drasi_lib::graph::control::ControlPlane` — struct; [source](../../lib/src/graph/control.rs#L450).
- `drasi_lib::graph::control::ControlTopologyCommit` — struct; [source](../../lib/src/graph/control.rs#L461).
- `drasi_lib::graph::control::Endpoint` — struct; [source](../../lib/src/graph/control.rs#L345).
- `drasi_lib::graph::control::PayloadBudget` — struct; [source](../../lib/src/graph/control.rs#L921).
- `drasi_lib::graph::control::PeerMessage` — struct; [source](../../lib/src/graph/control.rs#L84).
- `drasi_lib::graph::control::ReadinessObserver` — type alias; [source](../../lib/src/graph/control.rs#L459).
- `drasi_lib::graph::control::State` — struct; [source](../../lib/src/graph/control.rs#L352).
- `drasi_lib::graph::control::Target` — enum; [source](../../lib/src/graph/control.rs#L360).
- `drasi_lib::graph::creation::ComponentIds` — struct; [source](../../lib/src/graph/creation.rs#L6).
- `drasi_lib::graph::delivery::DeliveryAttempt` — enum; [source](../../lib/src/graph/delivery.rs#L100).
- `drasi_lib::graph::delivery::DeliveryError` — enum; [source](../../lib/src/graph/delivery.rs#L110).
- `drasi_lib::graph::delivery::DeliveryMode` — enum; [source](../../lib/src/graph/delivery.rs#L72).
- `drasi_lib::graph::delivery::DeliveryOptions` — struct; [source](../../lib/src/graph/delivery.rs#L36).
- `drasi_lib::graph::delivery::DeliveryProgress` — struct; [source](../../lib/src/graph/delivery.rs#L166).
- `drasi_lib::graph::delivery::DeliveryRunner` — struct; [source](../../lib/src/graph/delivery.rs#L322).
- `drasi_lib::graph::delivery::DeliveryTarget` — enum; [source](../../lib/src/graph/delivery.rs#L86).
- `drasi_lib::graph::delivery::Ledger` — struct; [source](../../lib/src/graph/delivery.rs#L176).
- `drasi_lib::graph::delivery::Receipt` — struct; [source](../../lib/src/graph/delivery.rs#L147).
- `drasi_lib::graph::delivery::StreamProgress` — struct; [source](../../lib/src/graph/delivery.rs#L156).
- `drasi_lib::graph::delivery::TransactionalDeliveryHandler` — trait; [source](../../lib/src/graph/delivery.rs#L57).
- `drasi_lib::graph::delivery::retirement::DeliveryReactionResource` — struct; [source](../../lib/src/graph/delivery/retirement.rs#L11).
- `drasi_lib::graph::delivery::retirement::DeliveryRetirement` — struct; [source](../../lib/src/graph/delivery/retirement.rs#L105).
- `drasi_lib::graph::delivery::retirement::DeliveryRetirementState` — struct; [source](../../lib/src/graph/delivery/retirement.rs#L25).
- `drasi_lib::graph::delivery::retirement::State` — struct; [source](../../lib/src/graph/delivery/retirement.rs#L17).
- `drasi_lib::graph::engine::DeliveryWork` — struct; [source](../../lib/src/graph/engine.rs#L2865).
- `drasi_lib::graph::engine::EdgeDefinition` — struct; [source](../../lib/src/graph/engine.rs#L460).
- `drasi_lib::graph::engine::EdgeSnapshot` — struct; [source](../../lib/src/graph/engine.rs#L492).
- `drasi_lib::graph::engine::Endpoint` — struct; [source](../../lib/src/graph/engine.rs#L448).
- `drasi_lib::graph::engine::FlowProgress` — struct; [source](../../lib/src/graph/engine.rs#L2840).
- `drasi_lib::graph::engine::Graph` — struct; [source](../../lib/src/graph/engine.rs#L1908).
- `drasi_lib::graph::engine::GraphBuilder` — struct; [source](../../lib/src/graph/engine.rs#L888).
- `drasi_lib::graph::engine::GraphControl` — struct; [source](../../lib/src/graph/engine.rs#L1771).
- `drasi_lib::graph::engine::GraphError` — enum; [source](../../lib/src/graph/engine.rs#L112).
- `drasi_lib::graph::engine::GraphResult` — type alias; [source](../../lib/src/graph/engine.rs#L84).
- `drasi_lib::graph::engine::GraphRun` — struct; [source](../../lib/src/graph/engine.rs#L2462).
- `drasi_lib::graph::engine::GraphSnapshot` — struct; [source](../../lib/src/graph/engine.rs#L503).
- `drasi_lib::graph::engine::GraphState` — enum; [source](../../lib/src/graph/engine.rs#L432).
- `drasi_lib::graph::engine::Incoming` — struct; [source](../../lib/src/graph/engine.rs#L2627).
- `drasi_lib::graph::engine::NodeObject` — enum; [source](../../lib/src/graph/engine.rs#L586).
- `drasi_lib::graph::engine::NodeSnapshot` — struct; [source](../../lib/src/graph/engine.rs#L480).
- `drasi_lib::graph::engine::NodeWorkBudget` — struct; [source](../../lib/src/graph/engine.rs#L3122).
- `drasi_lib::graph::engine::Outgoing` — struct; [source](../../lib/src/graph/engine.rs#L2640).
- `drasi_lib::graph::engine::PendingInput` — struct; [source](../../lib/src/graph/engine.rs#L2893).
- `drasi_lib::graph::engine::PipeDefinitionError` — struct; [source](../../lib/src/graph/engine.rs#L86).
- `drasi_lib::graph::engine::PipeGuard` — struct; [source](../../lib/src/graph/engine.rs#L2599).
- `drasi_lib::graph::engine::SourceRouting` — struct; [source](../../lib/src/graph/engine.rs#L3112).
- `drasi_lib::graph::engine::TransformerCall` — enum; [source](../../lib/src/graph/engine.rs#L3666).
- `drasi_lib::graph::engine::addition::ComponentAddition` — struct; [source](../../lib/src/graph/engine/addition.rs#L260).
- `drasi_lib::graph::engine::addition::ComponentHandle` — struct; [source](../../lib/src/graph/engine/addition.rs#L367).
- `drasi_lib::graph::engine::addition::RejectedAddition` — struct; [source](../../lib/src/graph/engine/addition.rs#L24).
- `drasi_lib::graph::engine::addition::RejectedResources` — struct; [source](../../lib/src/graph/engine/addition.rs#L114).
- `drasi_lib::graph::engine::configuration::CapturedComponentConfiguration` — enum; [source](../../lib/src/graph/engine/configuration.rs#L17).
- `drasi_lib::graph::engine::configuration::GraphConfigurationSnapshot` — struct; [source](../../lib/src/graph/engine/configuration.rs#L33).
- `drasi_lib::graph::engine::controller::Active` — struct; [source](../../lib/src/graph/engine/controller.rs#L2177).
- `drasi_lib::graph::engine::controller::Command` — enum; [source](../../lib/src/graph/engine/controller.rs#L580).
- `drasi_lib::graph::engine::controller::CommandReceiver` — struct; [source](../../lib/src/graph/engine/controller.rs#L848).
- `drasi_lib::graph::engine::controller::CommandSender` — struct; [source](../../lib/src/graph/engine/controller.rs#L837).
- `drasi_lib::graph::engine::controller::Completion` — struct; [source](../../lib/src/graph/engine/controller.rs#L2191).
- `drasi_lib::graph::engine::controller::ContextualCommand` — struct; [source](../../lib/src/graph/engine/controller.rs#L843).
- `drasi_lib::graph::engine::controller::ControlCompletion` — struct; [source](../../lib/src/graph/engine/controller.rs#L2695).
- `drasi_lib::graph::engine::controller::DrainCompletion` — struct; [source](../../lib/src/graph/engine/controller.rs#L2390).
- `drasi_lib::graph::engine::controller::DrainReply` — enum; [source](../../lib/src/graph/engine/controller.rs#L2348).
- `drasi_lib::graph::engine::controller::Draining` — struct; [source](../../lib/src/graph/engine/controller.rs#L2366).
- `drasi_lib::graph::engine::controller::ExecutionTasks` — struct; [source](../../lib/src/graph/engine/controller.rs#L2702).
- `drasi_lib::graph::engine::controller::FeedbackDrain` — struct; [source](../../lib/src/graph/engine/controller.rs#L2376).
- `drasi_lib::graph::engine::controller::HandleRequest` — enum; [source](../../lib/src/graph/engine/controller.rs#L2396).
- `drasi_lib::graph::engine::controller::HookScopes` — struct; [source](../../lib/src/graph/engine/controller.rs#L2100).
- `drasi_lib::graph::engine::controller::Instance` — struct; [source](../../lib/src/graph/engine/controller.rs#L74).
- `drasi_lib::graph::engine::controller::InstanceLease` — struct; [source](../../lib/src/graph/engine/controller.rs#L384).
- `drasi_lib::graph::engine::controller::InstanceSlot` — struct; [source](../../lib/src/graph/engine/controller.rs#L50).
- `drasi_lib::graph::engine::controller::MetadataChange` — struct; [source](../../lib/src/graph/engine/controller.rs#L389).
- `drasi_lib::graph::engine::controller::Operation` — enum; [source](../../lib/src/graph/engine/controller.rs#L2140).
- `drasi_lib::graph::engine::controller::Operations` — struct; [source](../../lib/src/graph/engine/controller.rs#L3630).
- `drasi_lib::graph::engine::controller::PeerDriver` — struct; [source](../../lib/src/graph/engine/controller.rs#L3497).
- `drasi_lib::graph::engine::controller::PendingActivation` — struct; [source](../../lib/src/graph/engine/controller.rs#L2286).
- `drasi_lib::graph::engine::controller::PendingHandleRequest` — struct; [source](../../lib/src/graph/engine/controller.rs#L7387).
- `drasi_lib::graph::engine::controller::ProvidedBinding` — struct; [source](../../lib/src/graph/engine/controller.rs#L2734).
- `drasi_lib::graph::engine::controller::ReconciliationReservation` — struct; [source](../../lib/src/graph/engine/controller.rs#L3679).
- `drasi_lib::graph::engine::controller::Retirement` — struct; [source](../../lib/src/graph/engine/controller.rs#L2084).
- `drasi_lib::graph::engine::controller::RetirementCompletion` — struct; [source](../../lib/src/graph/engine/controller.rs#L3380).
- `drasi_lib::graph::engine::controller::Starting` — struct; [source](../../lib/src/graph/engine/controller.rs#L2274).
- `drasi_lib::graph::engine::controller::StopReply` — enum; [source](../../lib/src/graph/engine/controller.rs#L2318).
- `drasi_lib::graph::engine::controller::Stopping` — struct; [source](../../lib/src/graph/engine/controller.rs#L2310).
- `drasi_lib::graph::engine::controller::reconcile::DesiredMutation` — enum; [source](../../lib/src/graph/engine/reconcile.rs#L32).
- `drasi_lib::graph::engine::controller::reconcile::PreparationSnapshot` — struct; [source](../../lib/src/graph/engine/reconcile.rs#L1688).
- `drasi_lib::graph::engine::controller::reconcile::Prepared` — struct; [source](../../lib/src/graph/engine/reconcile.rs#L1677).
- `drasi_lib::graph::engine::controller::reconcile::ReconciliationPreview` — struct; [source](../../lib/src/graph/engine/reconcile.rs#L76).
- `drasi_lib::graph::engine::controller::reconcile::ReconciliationReport` — struct; [source](../../lib/src/graph/engine/reconcile.rs#L223).
- `drasi_lib::graph::engine::edge_delivery::<local@844>::Waiting` — type alias; [source](../../lib/src/graph/engine/edge_delivery.rs#L844).
- `drasi_lib::graph::engine::edge_delivery::Admission` — enum; [source](../../lib/src/graph/engine/edge_delivery.rs#L114).
- `drasi_lib::graph::engine::edge_delivery::EdgeDelivery` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L104).
- `drasi_lib::graph::engine::edge_delivery::Replay` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L95).
- `drasi_lib::graph::engine::edge_delivery::Route` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L51).
- `drasi_lib::graph::engine::edge_delivery::Skipped` — type alias; [source](../../lib/src/graph/engine/edge_delivery.rs#L633).
- `drasi_lib::graph::engine::edge_delivery::State` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L62).
- `drasi_lib::graph::engine::edge_delivery::Switches` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L621).
- `drasi_lib::graph::engine::execution::GraphIdentity` — struct; [source](../../lib/src/graph/engine/execution.rs#L163).
- `drasi_lib::graph::engine::execution::Identity` — struct; [source](../../lib/src/graph/engine/execution.rs#L32).
- `drasi_lib::graph::engine::execution::ResourceIdentity` — struct; [source](../../lib/src/graph/engine/execution.rs#L96).
- `drasi_lib::graph::engine::execution::Task` — struct; [source](../../lib/src/graph/engine/execution.rs#L275).
- `drasi_lib::graph::engine::execution::TaskIdentity` — enum; [source](../../lib/src/graph/engine/execution.rs#L156).
- `drasi_lib::graph::engine::execution::Tasks` — struct; [source](../../lib/src/graph/engine/execution.rs#L281).
- `drasi_lib::graph::engine::identity::ComponentConflict` — struct; [source](../../lib/src/graph/engine/identity.rs#L7).
- `drasi_lib::graph::engine::input_progress::Fence` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L273).
- `drasi_lib::graph::engine::input_progress::InputOwner` — enum; [source](../../lib/src/graph/engine/input_progress.rs#L45).
- `drasi_lib::graph::engine::input_progress::InputProgress` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L57).
- `drasi_lib::graph::engine::input_progress::PreparedInput` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L51).
- `drasi_lib::graph::engine::port_progress::Inner` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L454).
- `drasi_lib::graph::engine::port_progress::JournalMember` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L398).
- `drasi_lib::graph::engine::port_progress::MemberState` — enum; [source](../../lib/src/graph/engine/port_progress.rs#L83).
- `drasi_lib::graph::engine::port_progress::Members` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L438).
- `drasi_lib::graph::engine::port_progress::PathStarts` — type alias; [source](../../lib/src/graph/engine/port_progress.rs#L491).
- `drasi_lib::graph::engine::port_progress::Pin` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L318).
- `drasi_lib::graph::engine::port_progress::PortView` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L494).
- `drasi_lib::graph::engine::port_progress::Recorded` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L98).
- `drasi_lib::graph::engine::port_progress::Saved` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L444).
- `drasi_lib::graph::engine::port_progress::StoredCheckpoint` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L116).
- `drasi_lib::graph::engine::port_progress::StoredView` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L107).
- `drasi_lib::graph::engine::port_progress::Subscriber` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L431).
- `drasi_lib::graph::engine::reaction_batching::Flushed` — enum; [source](../../lib/src/graph/engine/reaction_batching.rs#L42).
- `drasi_lib::graph::engine::reaction_batching::ReactionBatchState` — struct; [source](../../lib/src/graph/engine/reaction_batching.rs#L25).
- `drasi_lib::graph::engine::reaction_batching::RetainedInput` — struct; [source](../../lib/src/graph/engine/reaction_batching.rs#L15).
- `drasi_lib::graph::engine::reaction_batching::Settled` — enum; [source](../../lib/src/graph/engine/reaction_batching.rs#L50).
- `drasi_lib::graph::engine::reaction_delivery::FailureAction` — enum; [source](../../lib/src/graph/engine/reaction_delivery.rs#L44).
- `drasi_lib::graph::engine::reaction_delivery::ReactionDeliveryStatus` — struct; [source](../../lib/src/graph/engine/reaction_delivery.rs#L103).
- `drasi_lib::graph::engine::reaction_delivery::Status` — struct; [source](../../lib/src/graph/engine/reaction_delivery.rs#L95).
- `drasi_lib::graph::engine::recovery::Coverage` — struct; [source](../../lib/src/graph/engine/recovery.rs#L16).
- `drasi_lib::graph::engine::registry::GraphRegistrySnapshot` — struct; [source](../../lib/src/graph/engine/registry.rs#L44).
- `drasi_lib::graph::engine::registry::MetadataChanges` — struct; [source](../../lib/src/graph/engine/registry.rs#L18).
- `drasi_lib::graph::engine::resource_tasks::Outcome` — type alias; [source](../../lib/src/graph/engine/resource_tasks.rs#L40).
- `drasi_lib::graph::engine::resource_tasks::ResourceJob` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L48).
- `drasi_lib::graph::engine::resource_tasks::ResourceLease` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L435).
- `drasi_lib::graph::engine::resource_tasks::ResourceOperation` — enum; [source](../../lib/src/graph/engine/resource_tasks.rs#L34).
- `drasi_lib::graph::engine::resource_tasks::ResourceTasks` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L94).
- `drasi_lib::graph::engine::resource_tasks::Value` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L42).
- `drasi_lib::graph::engine::retirement::RecoveryFreeze` — struct; [source](../../lib/src/graph/engine/retirement.rs#L36).
- `drasi_lib::graph::engine::retirement::RetirementState` — struct; [source](../../lib/src/graph/engine/retirement.rs#L20).
- `drasi_lib::graph::engine::specification::ComponentCreationError` — struct; [source](../../lib/src/graph/engine/specification.rs#L816).
- `drasi_lib::graph::engine::specification::ComponentFactory` — trait; [source](../../lib/src/graph/engine/specification.rs#L864).
- `drasi_lib::graph::engine::specification::ComponentSpecification` — struct; [source](../../lib/src/graph/engine/specification.rs#L805).
- `drasi_lib::graph::engine::specification::ComponentUpdateContext` — struct; [source](../../lib/src/graph/engine/specification.rs#L1121).
- `drasi_lib::graph::engine::specification::ComponentUpdateExecution` — struct; [source](../../lib/src/graph/engine/specification.rs#L1136).
- `drasi_lib::graph::engine::specification::ConfigurationField` — struct; [source](../../lib/src/graph/engine/specification.rs#L188).
- `drasi_lib::graph::engine::specification::ConfigurationResolver` — trait; [source](../../lib/src/graph/engine/specification.rs#L998).
- `drasi_lib::graph::engine::specification::ConfigurationResolverResource` — struct; [source](../../lib/src/graph/engine/specification.rs#L1013).
- `drasi_lib::graph::engine::specification::ConfigurationSchema` — struct; [source](../../lib/src/graph/engine/specification.rs#L206).
- `drasi_lib::graph::engine::specification::ConfigurationType` — enum; [source](../../lib/src/graph/engine/specification.rs#L146).
- `drasi_lib::graph::engine::specification::ConfigurationValue` — enum; [source](../../lib/src/graph/engine/specification.rs#L35).
- `drasi_lib::graph::engine::specification::ConstructedComponent` — struct; [source](../../lib/src/graph/engine/specification.rs#L840).
- `drasi_lib::graph::engine::specification::ConstructionBindings` — struct; [source](../../lib/src/graph/engine/specification.rs#L1145).
- `drasi_lib::graph::engine::specification::ConstructionContext` — struct; [source](../../lib/src/graph/engine/specification.rs#L1102).
- `drasi_lib::graph::engine::specification::FactoryDescriptor` — struct; [source](../../lib/src/graph/engine/specification.rs#L796).
- `drasi_lib::graph::engine::specification::ResourceCleanup` — trait; [source](../../lib/src/graph/engine/specification.rs#L530).
- `drasi_lib::graph::engine::specification::ResourceConstructor` — trait; [source](../../lib/src/graph/engine/specification.rs#L535).
- `drasi_lib::graph::engine::specification::ResourceHandle` — struct; [source](../../lib/src/graph/engine/specification.rs#L556).
- `drasi_lib::graph::engine::specification::ResourceIdentity` — trait; [source](../../lib/src/graph/engine/specification.rs#L568).
- `drasi_lib::graph::engine::specification::ResourceOwnership` — enum; [source](../../lib/src/graph/engine/specification.rs#L515).
- `drasi_lib::graph::engine::specification::ResourceRequirement` — struct; [source](../../lib/src/graph/engine/specification.rs#L777).
- `drasi_lib::graph::engine::specification::ResourceRole` — enum; [source](../../lib/src/graph/engine/specification.rs#L496).
- `drasi_lib::graph::engine::specification::ResourceScopeIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L588).
- `drasi_lib::graph::engine::specification::ResourceSpecification` — struct; [source](../../lib/src/graph/engine/specification.rs#L521).
- `drasi_lib::graph::engine::specification::SharedResourceIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L608).
- `drasi_lib::graph::engine::specification::WeakResourceHandle` — struct; [source](../../lib/src/graph/engine/specification.rs#L627).
- `drasi_lib::graph::engine::specification::WeakResourceIdentity` — trait; [source](../../lib/src/graph/engine/specification.rs#L574).
- `drasi_lib::graph::engine::specification::WeakSharedResourceIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L578).
- `drasi_lib::graph::engine::state_lane::ConnectionControl` — struct; [source](../../lib/src/graph/engine/state_lane.rs#L255).
- `drasi_lib::graph::engine::state_lane::StateLane` — struct; [source](../../lib/src/graph/engine/state_lane.rs#L17).
- `drasi_lib::graph::engine::topology::BindingToken` — struct; [source](../../lib/src/graph/engine/topology.rs#L27).
- `drasi_lib::graph::engine::topology::ComponentConstruction` — enum; [source](../../lib/src/graph/engine/topology.rs#L69).
- `drasi_lib::graph::engine::topology::DesiredComponent` — struct; [source](../../lib/src/graph/engine/topology.rs#L75).
- `drasi_lib::graph::engine::topology::DesiredPipe` — enum; [source](../../lib/src/graph/engine/topology.rs#L45).
- `drasi_lib::graph::engine::topology::DesiredRelationship` — struct; [source](../../lib/src/graph/engine/topology.rs#L89).
- `drasi_lib::graph::engine::topology::DesiredTopology` — struct; [source](../../lib/src/graph/engine/topology.rs#L97).
- `drasi_lib::graph::engine::topology::FactoryRegistry` — struct; [source](../../lib/src/graph/engine/topology.rs#L136).
- `drasi_lib::graph::engine::topology::TopologyBindings` — struct; [source](../../lib/src/graph/engine/topology.rs#L253).
- `drasi_lib::graph::entities::ComponentEntity` — struct; [source](../../lib/src/graph/entities.rs#L118).
- `drasi_lib::graph::entities::ComponentEntityConstruction` — enum; [source](../../lib/src/graph/entities.rs#L104).
- `drasi_lib::graph::entities::GraphEntity` — enum; [source](../../lib/src/graph/entities.rs#L278).
- `drasi_lib::graph::entities::GraphEntityId` — enum; [source](../../lib/src/graph/entities.rs#L28).
- `drasi_lib::graph::entities::GraphEntityKind` — enum; [source](../../lib/src/graph/entities.rs#L95).
- `drasi_lib::graph::entities::GraphEntityLink` — struct; [source](../../lib/src/graph/entities.rs#L341).
- `drasi_lib::graph::entities::GraphEntityLinkKind` — enum; [source](../../lib/src/graph/entities.rs#L300).
- `drasi_lib::graph::entities::GraphTopology` — struct; [source](../../lib/src/graph/entities.rs#L348).
- `drasi_lib::graph::entities::PipeEntity` — struct; [source](../../lib/src/graph/entities.rs#L195).
- `drasi_lib::graph::entities::PipeRepresentation` — enum; [source](../../lib/src/graph/entities.rs#L188).
- `drasi_lib::graph::entities::PluginEntity` — struct; [source](../../lib/src/graph/entities.rs#L155).
- `drasi_lib::graph::entities::PluginFamilyEntity` — struct; [source](../../lib/src/graph/entities.rs#L169).
- `drasi_lib::graph::entities::ResourceEntity` — struct; [source](../../lib/src/graph/entities.rs#L147).
- `drasi_lib::graph::entities::SubscriptionPipeEntity` — struct; [source](../../lib/src/graph/entities.rs#L236).
- `drasi_lib::graph::feedback::Activity` — struct; [source](../../lib/src/graph/feedback.rs#L32).
- `drasi_lib::graph::feedback::State` — struct; [source](../../lib/src/graph/feedback.rs#L24).
- `drasi_lib::graph::feedback::Work` — struct; [source](../../lib/src/graph/feedback.rs#L38).
- `drasi_lib::graph::graph_bootstrap::BootstrapHandover` — type alias; [source](../../lib/src/graph/graph_bootstrap.rs#L2334).
- `drasi_lib::graph::graph_bootstrap::BootstrapProviderComponent` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L2172).
- `drasi_lib::graph::graph_bootstrap::BootstrapProviderFactory` — type alias; [source](../../lib/src/graph/graph_bootstrap.rs#L1918).
- `drasi_lib::graph::graph_bootstrap::BootstrapRelay` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L2340).
- `drasi_lib::graph::graph_bootstrap::BootstrapReply` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L150).
- `drasi_lib::graph::graph_bootstrap::BootstrapSessionItem` — enum; [source](../../lib/src/graph/graph_bootstrap.rs#L343).
- `drasi_lib::graph::graph_bootstrap::BootstrapSessionReader` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L397).
- `drasi_lib::graph::graph_bootstrap::BootstrapSnapshotServer` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1095).
- `drasi_lib::graph::graph_bootstrap::BootstrapStateIntent` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L357).
- `drasi_lib::graph::graph_bootstrap::Collected` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1229).
- `drasi_lib::graph::graph_bootstrap::Handover` — enum; [source](../../lib/src/graph/graph_bootstrap.rs#L1164).
- `drasi_lib::graph::graph_bootstrap::Handovers` — type alias; [source](../../lib/src/graph/graph_bootstrap.rs#L1174).
- `drasi_lib::graph::graph_bootstrap::PipeBootstrapProvider` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1244).
- `drasi_lib::graph::graph_bootstrap::Prepared` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1237).
- `drasi_lib::graph::graph_bootstrap::ProducerState` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1176).
- `drasi_lib::graph::graph_bootstrap::ProviderScan` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1923).
- `drasi_lib::graph::graph_bootstrap::ProviderServer` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1956).
- `drasi_lib::graph::graph_bootstrap::ProviderState` — enum; [source](../../lib/src/graph/graph_bootstrap.rs#L1947).
- `drasi_lib::graph::graph_bootstrap::ReplyStateSink` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L161).
- `drasi_lib::graph::graph_bootstrap::RereadCheck` — type alias; [source](../../lib/src/graph/graph_bootstrap.rs#L48).
- `drasi_lib::graph::graph_bootstrap::SavedSessions` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L1184).
- `drasi_lib::graph::graph_bootstrap::SessionState` — struct; [source](../../lib/src/graph/graph_bootstrap.rs#L668).
- `drasi_lib::graph::hooks::ApplyContext` — struct; [source](../../lib/src/graph/hooks.rs#L104).
- `drasi_lib::graph::hooks::DisposeContext` — struct; [source](../../lib/src/graph/hooks.rs#L94).
- `drasi_lib::graph::hooks::InitializeContext` — struct; [source](../../lib/src/graph/hooks.rs#L53).
- `drasi_lib::graph::hooks::PauseContext` — struct; [source](../../lib/src/graph/hooks.rs#L72).
- `drasi_lib::graph::hooks::ResumeContext` — struct; [source](../../lib/src/graph/hooks.rs#L79).
- `drasi_lib::graph::hooks::StartContext` — struct; [source](../../lib/src/graph/hooks.rs#L60).
- `drasi_lib::graph::hooks::StopContext` — struct; [source](../../lib/src/graph/hooks.rs#L86).
- `drasi_lib::graph::inspection::GraphInspection` — struct; [source](../../lib/src/graph/inspection.rs#L28).
- `drasi_lib::graph::inspection::GraphInspectionResource` — struct; [source](../../lib/src/graph/inspection.rs#L159).
- `drasi_lib::graph::inspection::GraphInspector` — struct; [source](../../lib/src/graph/inspection.rs#L61).
- `drasi_lib::graph::inspection::History` — struct; [source](../../lib/src/graph/inspection.rs#L45).
- `drasi_lib::graph::inspection::InspectionState` — struct; [source](../../lib/src/graph/inspection.rs#L49).
- `drasi_lib::graph::inspection::PublicationObserver` — trait; [source](../../lib/src/graph/inspection.rs#L55).
- `drasi_lib::graph::inspection::TopologySource` — struct; [source](../../lib/src/graph/inspection.rs#L192).
- `drasi_lib::graph::inspection::TopologySourceFactory` — struct; [source](../../lib/src/graph/inspection.rs#L676).
- `drasi_lib::graph::instance::DriverPublication` — struct; [source](../../lib/src/graph/instance.rs#L205).
- `drasi_lib::graph::instance::DriverState` — enum; [source](../../lib/src/graph/instance.rs#L155).
- `drasi_lib::graph::instance::Entry` — struct; [source](../../lib/src/graph/instance.rs#L233).
- `drasi_lib::graph::instance::GraphCleanupError` — struct; [source](../../lib/src/graph/instance.rs#L42).
- `drasi_lib::graph::instance::GraphHandle` — struct; [source](../../lib/src/graph/instance.rs#L507).
- `drasi_lib::graph::instance::GraphInfo` — struct; [source](../../lib/src/graph/instance.rs#L34).
- `drasi_lib::graph::instance::GraphLease` — struct; [source](../../lib/src/graph/instance.rs#L163).
- `drasi_lib::graph::instance::GraphSlot` — struct; [source](../../lib/src/graph/instance.rs#L162).
- `drasi_lib::graph::instance::InstanceGraph` — struct; [source](../../lib/src/graph/instance.rs#L613).
- `drasi_lib::graph::instance::InstanceLifecycle` — struct; [source](../../lib/src/graph/instance.rs#L603).
- `drasi_lib::graph::instance::PendingComponents` — struct; [source](../../lib/src/graph/instance.rs#L938).
- `drasi_lib::graph::instance::RejectedBatches` — struct; [source](../../lib/src/graph/instance.rs#L104).
- `drasi_lib::graph::instance::StartupCancellation` — struct; [source](../../lib/src/graph/instance.rs#L675).
- `drasi_lib::graph::instance_ops::InstanceConfigurationSnapshot` — struct; [source](../../lib/src/graph/instance_ops.rs#L19).
- `drasi_lib::graph::inventory::GraphInventory` — struct; [source](../../lib/src/graph/inventory.rs#L77).
- `drasi_lib::graph::inventory::GraphScope` — struct; [source](../../lib/src/graph/inventory.rs#L21).
- `drasi_lib::graph::inventory::GraphScopeOwner` — struct; [source](../../lib/src/graph/inventory.rs#L57).
- `drasi_lib::graph::inventory::GraphScopeSnapshot` — struct; [source](../../lib/src/graph/inventory.rs#L63).
- `drasi_lib::graph::inventory::ScopedGraphEntityId` — struct; [source](../../lib/src/graph/inventory.rs#L51).
- `drasi_lib::graph::inventory::ScopedGraphEntityLink` — struct; [source](../../lib/src/graph/inventory.rs#L70).
- `drasi_lib::graph::journal_budget::JournalAppend` — struct; [source](../../lib/src/graph/journal_budget.rs#L14).
- `drasi_lib::graph::journal_budget::JournalBudget` — struct; [source](../../lib/src/graph/journal_budget.rs#L8).
- `drasi_lib::graph::lifecycle::ActivationCoupling` — enum; [source](../../lib/src/graph/lifecycle.rs#L882).
- `drasi_lib::graph::lifecycle::BindingState` — enum; [source](../../lib/src/graph/lifecycle.rs#L143).
- `drasi_lib::graph::lifecycle::BootstrapWindowLimits` — struct; [source](../../lib/src/graph/lifecycle.rs#L896).
- `drasi_lib::graph::lifecycle::ComponentFailure` — struct; [source](../../lib/src/graph/lifecycle.rs#L486).
- `drasi_lib::graph::lifecycle::ComponentGeneration` — struct; [source](../../lib/src/graph/lifecycle.rs#L109).
- `drasi_lib::graph::lifecycle::ComponentHealth` — enum; [source](../../lib/src/graph/lifecycle.rs#L135).
- `drasi_lib::graph::lifecycle::ComponentInterrupted` — struct; [source](../../lib/src/graph/lifecycle.rs#L210).
- `drasi_lib::graph::lifecycle::ComponentLifecycle` — enum; [source](../../lib/src/graph/lifecycle.rs#L124).
- `drasi_lib::graph::lifecycle::ComponentOperationError` — struct; [source](../../lib/src/graph/lifecycle.rs#L253).
- `drasi_lib::graph::lifecycle::ComponentPanic` — struct; [source](../../lib/src/graph/lifecycle.rs#L179).
- `drasi_lib::graph::lifecycle::ComponentUnwind` — struct; [source](../../lib/src/graph/lifecycle.rs#L199).
- `drasi_lib::graph::lifecycle::CreationOutcome` — enum; [source](../../lib/src/graph/lifecycle.rs#L683).
- `drasi_lib::graph::lifecycle::DataAvailability` — enum; [source](../../lib/src/graph/lifecycle.rs#L152).
- `drasi_lib::graph::lifecycle::DependencyWait` — enum; [source](../../lib/src/graph/lifecycle.rs#L525).
- `drasi_lib::graph::lifecycle::DeploymentReport` — struct; [source](../../lib/src/graph/lifecycle.rs#L694).
- `drasi_lib::graph::lifecycle::FailureDisposition` — enum; [source](../../lib/src/graph/lifecycle.rs#L173).
- `drasi_lib::graph::lifecycle::FailurePhase` — enum; [source](../../lib/src/graph/lifecycle.rs#L161).
- `drasi_lib::graph::lifecycle::ForceCancellationReport` — struct; [source](../../lib/src/graph/lifecycle.rs#L734).
- `drasi_lib::graph::lifecycle::ForceCancellationResourceUnavailable` — struct; [source](../../lib/src/graph/lifecycle.rs#L751).
- `drasi_lib::graph::lifecycle::ForceCancellationScopeError` — struct; [source](../../lib/src/graph/lifecycle.rs#L744).
- `drasi_lib::graph::lifecycle::GraphRevision` — struct; [source](../../lib/src/graph/lifecycle.rs#L104).
- `drasi_lib::graph::lifecycle::GraphSelection` — enum; [source](../../lib/src/graph/lifecycle.rs#L1000).
- `drasi_lib::graph::lifecycle::HealthObservation` — struct; [source](../../lib/src/graph/lifecycle.rs#L992).
- `drasi_lib::graph::lifecycle::LifecyclePolicy` — struct; [source](../../lib/src/graph/lifecycle.rs#L981).
- `drasi_lib::graph::lifecycle::LifecycleReportError` — enum; [source](../../lib/src/graph/lifecycle.rs#L757).
- `drasi_lib::graph::lifecycle::LifecycleTimeoutError` — struct; [source](../../lib/src/graph/lifecycle.rs#L32).
- `drasi_lib::graph::lifecycle::ObservedComponent` — struct; [source](../../lib/src/graph/lifecycle.rs#L576).
- `drasi_lib::graph::lifecycle::ObservedGraph` — struct; [source](../../lib/src/graph/lifecycle.rs#L823).
- `drasi_lib::graph::lifecycle::ObservedRelationship` — struct; [source](../../lib/src/graph/lifecycle.rs#L666).
- `drasi_lib::graph::lifecycle::ObservedResource` — struct; [source](../../lib/src/graph/lifecycle.rs#L873).
- `drasi_lib::graph::lifecycle::OperationDeadline` — struct; [source](../../lib/src/graph/lifecycle.rs#L49).
- `drasi_lib::graph::lifecycle::OperationEpoch` — struct; [source](../../lib/src/graph/lifecycle.rs#L112).
- `drasi_lib::graph::lifecycle::OperationSummary` — enum; [source](../../lib/src/graph/lifecycle.rs#L676).
- `drasi_lib::graph::lifecycle::RealizationState` — enum; [source](../../lib/src/graph/lifecycle.rs#L115).
- `drasi_lib::graph::lifecycle::RelationshipPolicy` — struct; [source](../../lib/src/graph/lifecycle.rs#L915).
- `drasi_lib::graph::lifecycle::RelationshipProducer` — struct; [source](../../lib/src/graph/lifecycle.rs#L835).
- `drasi_lib::graph::lifecycle::RemovalPolicy` — enum; [source](../../lib/src/graph/lifecycle.rs#L888).
- `drasi_lib::graph::lifecycle::ResourceRealization` — enum; [source](../../lib/src/graph/lifecycle.rs#L865).
- `drasi_lib::graph::lifecycle::ResourceUnwind` — struct; [source](../../lib/src/graph/lifecycle.rs#L222).
- `drasi_lib::graph::lifecycle::StartOutcome` — enum; [source](../../lib/src/graph/lifecycle.rs#L702).
- `drasi_lib::graph::lifecycle::StartReport` — struct; [source](../../lib/src/graph/lifecycle.rs#L712).
- `drasi_lib::graph::lifecycle::StartupSupersededError` — struct; [source](../../lib/src/graph/lifecycle.rs#L43).
- `drasi_lib::graph::lifecycle::StopOutcome` — enum; [source](../../lib/src/graph/lifecycle.rs#L719).
- `drasi_lib::graph::lifecycle::StopReport` — struct; [source](../../lib/src/graph/lifecycle.rs#L727).
- `drasi_lib::graph::middleware::MiddlewareTransformer` — struct; [source](../../lib/src/graph/middleware.rs#L260).
- `drasi_lib::graph::middleware::MiddlewareTransformerDefinition` — struct; [source](../../lib/src/graph/middleware.rs#L64).
- `drasi_lib::graph::middleware::MiddlewareTransformerFactory` — struct; [source](../../lib/src/graph/middleware.rs#L704).
- `drasi_lib::graph::middleware::PendingWakeup` — struct; [source](../../lib/src/graph/middleware.rs#L194).
- `drasi_lib::graph::middleware::ProcessingGuard` — struct; [source](../../lib/src/graph/middleware.rs#L177).
- `drasi_lib::graph::middleware_recovery::Configuration` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L67).
- `drasi_lib::graph::middleware_recovery::DurableMiddlewareOptions` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L48).
- `drasi_lib::graph::middleware_recovery::InputReceipt` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L75).
- `drasi_lib::graph::middleware_recovery::JournalRecord` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L137).
- `drasi_lib::graph::middleware_recovery::MiddlewareRecoveryError` — enum; [source](../../lib/src/graph/middleware_recovery.rs#L57).
- `drasi_lib::graph::middleware_recovery::Recovered` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L151).
- `drasi_lib::graph::middleware_recovery::RetainedOutput` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L145).
- `drasi_lib::graph::middleware_recovery::TransformOperationError` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L177).
- `drasi_lib::graph::middleware_recovery::TransformStore` — struct; [source](../../lib/src/graph/middleware_recovery.rs#L162).
- `drasi_lib::graph::ordered_heap::Head` — type alias; [source](../../lib/src/graph/ordered_heap.rs#L81).
- `drasi_lib::graph::ordered_heap::OrderedHeap` — struct; [source](../../lib/src/graph/ordered_heap.rs#L88).
- `drasi_lib::graph::ordered_heap::PriorityQueueEvent` — struct; [source](../../lib/src/graph/ordered_heap.rs#L18).
- `drasi_lib::graph::ordered_heap::QueueOrder` — trait; [source](../../lib/src/graph/ordered_heap.rs#L10).
- `drasi_lib::graph::ordered_heap::StreamKey` — enum; [source](../../lib/src/graph/ordered_heap.rs#L75).
- `drasi_lib::graph::output_bindings::OutputBindingError` — enum; [source](../../lib/src/graph/output_bindings.rs#L86).
- `drasi_lib::graph::output_bindings::OutputBindingState` — struct; [source](../../lib/src/graph/output_bindings.rs#L330).
- `drasi_lib::graph::output_bindings::OutputBindings` — struct; [source](../../lib/src/graph/output_bindings.rs#L35).
- `drasi_lib::graph::output_bindings::OutputDestination` — struct; [source](../../lib/src/graph/output_bindings.rs#L22).
- `drasi_lib::graph::output_bindings::OutputReservations` — struct; [source](../../lib/src/graph/output_bindings.rs#L59).
- `drasi_lib::graph::output_bindings::Record` — struct; [source](../../lib/src/graph/output_bindings.rs#L110).
- `drasi_lib::graph::output_bindings::SharedDestination` — struct; [source](../../lib/src/graph/output_bindings.rs#L44).
- `drasi_lib::graph::output_bindings::StandaloneOwner` — struct; [source](../../lib/src/graph/output_bindings.rs#L340).
- `drasi_lib::graph::output_bootstrap::Handover` — struct; [source](../../lib/src/graph/output_bootstrap.rs#L28).
- `drasi_lib::graph::output_bootstrap::OutputBootstrapProvider` — struct; [source](../../lib/src/graph/output_bootstrap.rs#L42).
- `drasi_lib::graph::output_bootstrap::OutputOwner` — struct; [source](../../lib/src/graph/output_bootstrap.rs#L20).
- `drasi_lib::graph::output_bootstrap::Prepared` — struct; [source](../../lib/src/graph/output_bootstrap.rs#L35).
- `drasi_lib::graph::output_catalogue::Baseline` — enum; [source](../../lib/src/graph/output_catalogue.rs#L844).
- `drasi_lib::graph::output_catalogue::CapturedView` — struct; [source](../../lib/src/graph/output_catalogue.rs#L850).
- `drasi_lib::graph::output_catalogue::CurrentStateRead` — struct; [source](../../lib/src/graph/output_catalogue.rs#L883).
- `drasi_lib::graph::output_catalogue::FencedOutputFollow` — struct; [source](../../lib/src/graph/output_catalogue.rs#L958).
- `drasi_lib::graph::output_catalogue::OutputCatalogue` — struct; [source](../../lib/src/graph/output_catalogue.rs#L86).
- `drasi_lib::graph::output_catalogue::OutputCatchUp` — struct; [source](../../lib/src/graph/output_catalogue.rs#L491).
- `drasi_lib::graph::output_catalogue::OutputHandle` — struct; [source](../../lib/src/graph/output_catalogue.rs#L499).
- `drasi_lib::graph::output_catalogue::OutputReadDescription` — struct; [source](../../lib/src/graph/output_catalogue.rs#L71).
- `drasi_lib::graph::output_catalogue::ProviderAttachment` — struct; [source](../../lib/src/graph/output_catalogue.rs#L105).
- `drasi_lib::graph::output_catalogue::Provision` — enum; [source](../../lib/src/graph/output_catalogue.rs#L60).
- `drasi_lib::graph::output_catalogue::ReadResult` — type alias; [source](../../lib/src/graph/output_catalogue.rs#L40).
- `drasi_lib::graph::output_catalogue::Resolved` — struct; [source](../../lib/src/graph/output_catalogue.rs#L93).
- `drasi_lib::graph::output_catalogue::projection::ProjectionRoute` — struct; [source](../../lib/src/graph/output_catalogue/projection.rs#L14).
- `drasi_lib::graph::output_catalogue::projection::Stage` — struct; [source](../../lib/src/graph/output_catalogue/projection.rs#L7).
- `drasi_lib::graph::pipe::AcceptanceState` — enum; [source](../../lib/src/graph/pipe.rs#L73).
- `drasi_lib::graph::pipe::Acknowledgement` — trait; [source](../../lib/src/graph/pipe.rs#L116).
- `drasi_lib::graph::pipe::BatchSendFailure` — struct; [source](../../lib/src/graph/pipe.rs#L107).
- `drasi_lib::graph::pipe::Delivery` — struct; [source](../../lib/src/graph/pipe.rs#L129).
- `drasi_lib::graph::pipe::EnqueueReceipt` — struct; [source](../../lib/src/graph/pipe.rs#L24).
- `drasi_lib::graph::pipe::EnvelopeReceiver` — trait; [source](../../lib/src/graph/pipe.rs#L297).
- `drasi_lib::graph::pipe::EnvelopeSender` — trait; [source](../../lib/src/graph/pipe.rs#L186).
- `drasi_lib::graph::pipe::HandlingOutcome` — enum; [source](../../lib/src/graph/pipe.rs#L53).
- `drasi_lib::graph::pipe::InputMergePolicy` — enum; [source](../../lib/src/graph/pipe.rs#L79).
- `drasi_lib::graph::pipe::Pipe` — trait; [source](../../lib/src/graph/pipe.rs#L341).
- `drasi_lib::graph::pipe::RetainedInput` — trait; [source](../../lib/src/graph/pipe.rs#L239).
- `drasi_lib::graph::pipe::RetainedInputs` — struct; [source](../../lib/src/graph/pipe.rs#L254).
- `drasi_lib::graph::pipe::SendFailure` — struct; [source](../../lib/src/graph/pipe.rs#L62).
- `drasi_lib::graph::pipe::batching::BatchBuffer` — struct; [source](../../lib/src/graph/pipe/batching.rs#L10).
- `drasi_lib::graph::pipe_metrics::PipeMetrics` — struct; [source](../../lib/src/graph/pipe_metrics.rs#L29).
- `drasi_lib::graph::pipe_metrics::PipeMetricsSnapshot` — struct; [source](../../lib/src/graph/pipe_metrics.rs#L17).
- `drasi_lib::graph::pipeline::InstanceIndexProvider` — struct; [source](../../lib/src/graph/pipeline.rs#L83).
- `drasi_lib::graph::pipeline::MemoryQueryProvider` — struct; [source](../../lib/src/graph/pipeline.rs#L32).
- `drasi_lib::graph::pipeline::PipelineBuilder` — struct; [source](../../lib/src/graph/pipeline.rs#L134).
- `drasi_lib::graph::producer_progress::GraphInputProgress` — struct; [source](../../lib/src/graph/producer_progress.rs#L57).
- `drasi_lib::graph::producer_progress::PositionedInput` — struct; [source](../../lib/src/graph/producer_progress.rs#L71).
- `drasi_lib::graph::producer_progress::ProducerBoundary` — enum; [source](../../lib/src/graph/producer_progress.rs#L77).
- `drasi_lib::graph::producer_progress::QueryInputOwner` — struct; [source](../../lib/src/graph/producer_progress.rs#L34).
- `drasi_lib::graph::qos_pipe::Ack` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1898).
- `drasi_lib::graph::qos_pipe::BatchAck` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1950).
- `drasi_lib::graph::qos_pipe::BatchCollection` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1933).
- `drasi_lib::graph::qos_pipe::BatchLease` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1937).
- `drasi_lib::graph::qos_pipe::Binding` — struct; [source](../../lib/src/graph/qos_pipe.rs#L480).
- `drasi_lib::graph::qos_pipe::Bindings` — struct; [source](../../lib/src/graph/qos_pipe.rs#L471).
- `drasi_lib::graph::qos_pipe::Cursor` — struct; [source](../../lib/src/graph/qos_pipe.rs#L238).
- `drasi_lib::graph::qos_pipe::Endpoint` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1789).
- `drasi_lib::graph::qos_pipe::Metadata` — struct; [source](../../lib/src/graph/qos_pipe.rs#L245).
- `drasi_lib::graph::qos_pipe::Persistent` — struct; [source](../../lib/src/graph/qos_pipe.rs#L487).
- `drasi_lib::graph::qos_pipe::QosChannel` — struct; [source](../../lib/src/graph/qos_pipe.rs#L526).
- `drasi_lib::graph::qos_pipe::QosChannelDefinition` — struct; [source](../../lib/src/graph/qos_pipe.rs#L53).
- `drasi_lib::graph::qos_pipe::QosChannelProgress` — struct; [source](../../lib/src/graph/qos_pipe.rs#L547).
- `drasi_lib::graph::qos_pipe::QosJournalOptions` — struct; [source](../../lib/src/graph/qos_pipe.rs#L557).
- `drasi_lib::graph::qos_pipe::QosPipe` — struct; [source](../../lib/src/graph/qos_pipe.rs#L2265).
- `drasi_lib::graph::qos_pipe::QosPipeConfig` — struct; [source](../../lib/src/graph/qos_pipe.rs#L111).
- `drasi_lib::graph::qos_pipe::Receiver` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1927).
- `drasi_lib::graph::qos_pipe::RetainedCursor` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1981).
- `drasi_lib::graph::qos_pipe::Sender` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1884).
- `drasi_lib::graph::qos_pipe::State` — struct; [source](../../lib/src/graph/qos_pipe.rs#L259).
- `drasi_lib::graph::qos_pipe::SubscriptionStart` — enum; [source](../../lib/src/graph/qos_pipe.rs#L43).
- `drasi_lib::graph::qos_pipe::WakeOnDrop` — struct; [source](../../lib/src/graph/qos_pipe.rs#L1702).
- `drasi_lib::graph::qos_pipe::admission::AdmissionOptions` — struct; [source](../../lib/src/graph/qos_pipe/admission.rs#L15).
- `drasi_lib::graph::qos_pipe::admission::AdmissionState` — struct; [source](../../lib/src/graph/qos_pipe/admission.rs#L98).
- `drasi_lib::graph::qos_pipe::admission::Producer` — struct; [source](../../lib/src/graph/qos_pipe/admission.rs#L89).
- `drasi_lib::graph::qos_pipe::admission::Receipt` — struct; [source](../../lib/src/graph/qos_pipe/admission.rs#L82).
- `drasi_lib::graph::qos_pipe::admission::WakeIfFenced` — struct; [source](../../lib/src/graph/qos_pipe/admission.rs#L72).
- `drasi_lib::graph::qos_pipe::ingress::ActivationFailure` — enum; [source](../../lib/src/graph/qos_pipe/ingress.rs#L93).
- `drasi_lib::graph::qos_pipe::ingress::AdmissionActivation` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L737).
- `drasi_lib::graph::qos_pipe::ingress::AdmissionLease` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L731).
- `drasi_lib::graph::qos_pipe::ingress::Binding` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L83).
- `drasi_lib::graph::qos_pipe::ingress::FeedbackAdmission` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L915).
- `drasi_lib::graph::qos_pipe::ingress::QueuedRequest` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L13).
- `drasi_lib::graph::qos_pipe::ingress::Reply` — type alias; [source](../../lib/src/graph/qos_pipe/ingress.rs#L11).
- `drasi_lib::graph::qos_pipe::ingress::Request` — enum; [source](../../lib/src/graph/qos_pipe/ingress.rs#L18).
- `drasi_lib::graph::qos_pipe::ingress::SourceAdmission` — struct; [source](../../lib/src/graph/qos_pipe/ingress.rs#L66).
- `drasi_lib::graph::qos_pipe::recovery::QosRecoveryOptions` — enum; [source](../../lib/src/graph/qos_pipe/recovery.rs#L6).
- `drasi_lib::graph::qos_pipe::replay::ReplayOptions` — struct; [source](../../lib/src/graph/qos_pipe/replay.rs#L13).
- `drasi_lib::graph::qos_pipe::replay::ReplayScan` — struct; [source](../../lib/src/graph/qos_pipe/replay.rs#L49).
- `drasi_lib::graph::qos_pipe::replay::ReplaySetup` — struct; [source](../../lib/src/graph/qos_pipe/replay.rs#L256).
- `drasi_lib::graph::qos_pipe::replay::ReplayState` — struct; [source](../../lib/src/graph/qos_pipe/replay.rs#L37).
- `drasi_lib::graph::qos_pipe::retirement::QosRetirement` — struct; [source](../../lib/src/graph/qos_pipe/retirement.rs#L6).
- `drasi_lib::graph::qos_pipe::shared::Action` — enum; [source](../../lib/src/graph/qos_pipe/shared.rs#L157).
- `drasi_lib::graph::qos_pipe::shared::QosReservation` — struct; [source](../../lib/src/graph/qos_pipe/shared.rs#L118).
- `drasi_lib::graph::qos_pipe::shared::Reply` — type alias; [source](../../lib/src/graph/qos_pipe/shared.rs#L212).
- `drasi_lib::graph::qos_pipe::shared::SharedChannel` — struct; [source](../../lib/src/graph/qos_pipe/shared.rs#L19).
- `drasi_lib::graph::qos_pipe::shared::SharedMutation` — struct; [source](../../lib/src/graph/qos_pipe/shared.rs#L214).
- `drasi_lib::graph::qos_pipe::shared::SubscriberWrite` — struct; [source](../../lib/src/graph/qos_pipe/shared.rs#L183).
- `drasi_lib::graph::qos_pipe::shared::Update` — struct; [source](../../lib/src/graph/qos_pipe/shared.rs#L207).
- `drasi_lib::graph::query::ContinuousQueryFactory` — struct; [source](../../lib/src/graph/query.rs#L160).
- `drasi_lib::graph::query::QueryIndexProviderResource` — struct; [source](../../lib/src/graph/query.rs#L74).
- `drasi_lib::graph::query_api::GraphQueryProgress` — struct; [source](../../lib/src/graph/query_api.rs#L35).
- `drasi_lib::graph::query_api::QueryApi` — struct; [source](../../lib/src/graph/query_api.rs#L42).
- `drasi_lib::graph::query_api::QueryApiOutput` — enum; [source](../../lib/src/graph/query_api.rs#L25).
- `drasi_lib::graph::query_bootstrap::BootstrapRetirement` — trait; [source](../../lib/src/graph/query_bootstrap.rs#L118).
- `drasi_lib::graph::query_bootstrap::QueryBootstrapResource` — struct; [source](../../lib/src/graph/query_bootstrap.rs#L265).
- `drasi_lib::graph::query_bootstrap::SubscriberBootstrapProvider` — trait; [source](../../lib/src/graph/query_bootstrap.rs#L126).
- `drasi_lib::graph::query_catalog::CatalogInner` — struct; [source](../../lib/src/graph/query_catalog.rs#L249).
- `drasi_lib::graph::query_catalog::CatalogQuery` — struct; [source](../../lib/src/graph/query_catalog.rs#L36).
- `drasi_lib::graph::query_catalog::CatalogState` — struct; [source](../../lib/src/graph/query_catalog.rs#L57).
- `drasi_lib::graph::query_catalog::CatalogSubscription` — struct; [source](../../lib/src/graph/query_catalog.rs#L148).
- `drasi_lib::graph::query_catalog::ChannelLag` — struct; [source](../../lib/src/graph/query_catalog.rs#L88).
- `drasi_lib::graph::query_catalog::Delivered` — enum; [source](../../lib/src/graph/query_catalog.rs#L143).
- `drasi_lib::graph::query_catalog::DeliveryConfiguration` — struct; [source](../../lib/src/graph/query_catalog.rs#L65).
- `drasi_lib::graph::query_catalog::LocalQueryOutput` — struct; [source](../../lib/src/graph/query_catalog.rs#L24).
- `drasi_lib::graph::query_catalog::ObserverGate` — struct; [source](../../lib/src/graph/query_catalog.rs#L117).
- `drasi_lib::graph::query_catalog::QueryRegistration` — struct; [source](../../lib/src/graph/query_catalog.rs#L261).
- `drasi_lib::graph::query_catalog::QueryResultsCatalog` — struct; [source](../../lib/src/graph/query_catalog.rs#L256).
- `drasi_lib::graph::query_catalog::QueryResultsOutlet` — struct; [source](../../lib/src/graph/query_catalog.rs#L586).
- `drasi_lib::graph::query_catalog::QueryResultsOutletFactory` — struct; [source](../../lib/src/graph/query_catalog.rs#L648).
- `drasi_lib::graph::query_catalog::QuerySubscriptionHead` — struct; [source](../../lib/src/graph/query_catalog.rs#L155).
- `drasi_lib::graph::query_catalog::Subscriber` — enum; [source](../../lib/src/graph/query_catalog.rs#L72).
- `drasi_lib::graph::query_catalog::SubscriberReceiver` — enum; [source](../../lib/src/graph/query_catalog.rs#L80).
- `drasi_lib::graph::query_configuration::QueryDeclaration` — struct; [source](../../lib/src/graph/query_configuration.rs#L13).
- `drasi_lib::graph::query_configuration::QueryMiddlewareResource` — struct; [source](../../lib/src/graph/query_configuration.rs#L11).
- `drasi_lib::graph::query_construction::QueryAuthoring` — trait; [source](../../lib/src/graph/query_construction.rs#L15).
- `drasi_lib::graph::query_construction::QueryConstruction` — struct; [source](../../lib/src/graph/query_construction.rs#L32).
- `drasi_lib::graph::query_construction::QueryConstructor` — trait; [source](../../lib/src/graph/query_construction.rs#L66).
- `drasi_lib::graph::query_construction::QueryFactoryNotRegistered` — struct; [source](../../lib/src/graph/query_construction.rs#L11).
- `drasi_lib::graph::query_scheduling::QueryControlWakeup` — struct; [source](../../lib/src/graph/query_scheduling.rs#L171); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::graph::query_scheduling::QueryScheduledSource` — struct; [source](../../lib/src/graph/query_scheduling.rs#L186).
- `drasi_lib::graph::query_scheduling::QueryScheduledSourceFactory` — struct; [source](../../lib/src/graph/query_scheduling.rs#L317).
- `drasi_lib::graph::query_scheduling::QuerySchedulingObservation` — struct; [source](../../lib/src/graph/query_scheduling.rs#L134).
- `drasi_lib::graph::query_scheduling::QuerySchedulingResource` — struct; [source](../../lib/src/graph/query_scheduling.rs#L28).
- `drasi_lib::graph::query_scheduling::QuerySchedulingSession` — struct; [source](../../lib/src/graph/query_scheduling.rs#L127).
- `drasi_lib::graph::ranked_pipe::Binding` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L44).
- `drasi_lib::graph::ranked_pipe::Closure` — enum; [source](../../lib/src/graph/ranked_pipe.rs#L37).
- `drasi_lib::graph::ranked_pipe::Control` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L253).
- `drasi_lib::graph::ranked_pipe::Entry` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L50).
- `drasi_lib::graph::ranked_pipe::RankedInputPipeConfig` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L27).
- `drasi_lib::graph::ranked_pipe::RankedInputQueue` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L76).
- `drasi_lib::graph::ranked_pipe::RankedPipe` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L457).
- `drasi_lib::graph::ranked_pipe::Receiver` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L408).
- `drasi_lib::graph::ranked_pipe::Sender` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L288).
- `drasi_lib::graph::ranked_pipe::State` — struct; [source](../../lib/src/graph/ranked_pipe.rs#L67).
- `drasi_lib::graph::recovery::ComponentRecovery` — struct; [source](../../lib/src/graph/recovery.rs#L74).
- `drasi_lib::graph::recovery::ProcessingRecovery` — enum; [source](../../lib/src/graph/recovery.rs#L65).
- `drasi_lib::graph::recovery::RecoveryGuarantee` — enum; [source](../../lib/src/graph/recovery.rs#L41).
- `drasi_lib::graph::recovery::RecoveryIncompatibility` — enum; [source](../../lib/src/graph/recovery.rs#L263).
- `drasi_lib::graph::recovery::RecoveryIssue` — struct; [source](../../lib/src/graph/recovery.rs#L287).
- `drasi_lib::graph::recovery::RecoveryParticipant` — enum; [source](../../lib/src/graph/recovery.rs#L253).
- `drasi_lib::graph::recovery::RecoveryPathReport` — struct; [source](../../lib/src/graph/recovery.rs#L295).
- `drasi_lib::graph::recovery::RecoveryRequirement` — struct; [source](../../lib/src/graph/recovery.rs#L55).
- `drasi_lib::graph::recovery::RecoveryScope` — enum; [source](../../lib/src/graph/recovery.rs#L25).
- `drasi_lib::graph::recovery::RecoveryValidationError` — struct; [source](../../lib/src/graph/recovery.rs#L310).
- `drasi_lib::graph::retained_pipe::Ack` — struct; [source](../../lib/src/graph/retained_pipe.rs#L297).
- `drasi_lib::graph::retained_pipe::BatchAck` — struct; [source](../../lib/src/graph/retained_pipe.rs#L371).
- `drasi_lib::graph::retained_pipe::BatchCollection` — struct; [source](../../lib/src/graph/retained_pipe.rs#L347).
- `drasi_lib::graph::retained_pipe::BatchCursor` — struct; [source](../../lib/src/graph/retained_pipe.rs#L356).
- `drasi_lib::graph::retained_pipe::BatchLease` — struct; [source](../../lib/src/graph/retained_pipe.rs#L352).
- `drasi_lib::graph::retained_pipe::Receiver` — struct; [source](../../lib/src/graph/retained_pipe.rs#L341).
- `drasi_lib::graph::retained_pipe::ReplayGapPolicy` — enum; [source](../../lib/src/graph/retained_pipe.rs#L31).
- `drasi_lib::graph::retained_pipe::RetainedPipe` — struct; [source](../../lib/src/graph/retained_pipe.rs#L620).
- `drasi_lib::graph::retained_pipe::RetainedPipeConfig` — struct; [source](../../lib/src/graph/retained_pipe.rs#L47).
- `drasi_lib::graph::retained_pipe::RetainedStoreResource` — struct; [source](../../lib/src/graph/retained_pipe.rs#L38).
- `drasi_lib::graph::retained_pipe::SendAdmission` — struct; [source](../../lib/src/graph/retained_pipe.rs#L210).
- `drasi_lib::graph::retained_pipe::Sender` — struct; [source](../../lib/src/graph/retained_pipe.rs#L227).
- `drasi_lib::graph::retained_pipe::Shared` — struct; [source](../../lib/src/graph/retained_pipe.rs#L151).
- `drasi_lib::graph::retained_pipe::State` — struct; [source](../../lib/src/graph/retained_pipe.rs#L143).
- `drasi_lib::graph::retained_store::IndexedEnvelopeStore` — struct; [source](../../lib/src/graph/retained_store.rs#L360).
- `drasi_lib::graph::retained_store::IndexedJournalOptions` — struct; [source](../../lib/src/graph/retained_store.rs#L390).
- `drasi_lib::graph::retained_store::IndexedState` — struct; [source](../../lib/src/graph/retained_store.rs#L380).
- `drasi_lib::graph::retained_store::MemoryEnvelopeStore` — struct; [source](../../lib/src/graph/retained_store.rs#L114).
- `drasi_lib::graph::retained_store::MemoryState` — struct; [source](../../lib/src/graph/retained_store.rs#L105).
- `drasi_lib::graph::retained_store::RetainedEnvelopeStore` — trait; [source](../../lib/src/graph/retained_store.rs#L49).
- `drasi_lib::graph::retained_store::RetentionPolicy` — enum; [source](../../lib/src/graph/retained_store.rs#L36).
- `drasi_lib::graph::retained_store::StoredEnvelope` — struct; [source](../../lib/src/graph/retained_store.rs#L43).
- `drasi_lib::graph::retained_store::WriteFence` — struct; [source](../../lib/src/graph/retained_store.rs#L622).
- `drasi_lib::graph::runtime::InitialDeclarations` — struct; [source](../../lib/src/graph/runtime/mod.rs#L41).
- `drasi_lib::graph::runtime::Runtime` — struct; [source](../../lib/src/graph/runtime/mod.rs#L186).
- `drasi_lib::graph::runtime::events::ComponentKinds` — struct; [source](../../lib/src/graph/runtime/events.rs#L31).
- `drasi_lib::graph::runtime::events::Events` — struct; [source](../../lib/src/graph/runtime/events.rs#L23).
- `drasi_lib::graph::runtime::graph_query::GraphQuery` — struct; [source](../../lib/src/graph/runtime/graph_query.rs#L849).
- `drasi_lib::graph::runtime::graph_query::GraphQueryReceiver` — struct; [source](../../lib/src/graph/runtime/graph_query.rs#L1009).
- `drasi_lib::graph::runtime::graph_query::GraphQueryUpdate` — struct; [source](../../lib/src/graph/runtime/graph_query.rs#L359).
- `drasi_lib::graph::runtime::graph_query::QueryResultReader` — struct; [source](../../lib/src/graph/runtime/graph_query.rs#L1032).
- `drasi_lib::graph::runtime::managed::ManagedQueryContext` — struct; [source](../../lib/src/graph/runtime/managed.rs#L7).
- `drasi_lib::graph::runtime::managed::QueryInputDeclaration` — struct; [source](../../lib/src/graph/runtime/managed.rs#L12).
- `drasi_lib::graph::shared_storage::SharedStorageGroup` — struct; [source](../../lib/src/graph/shared_storage.rs#L14).
- `drasi_lib::graph::source_progress::CommittedProgressPublication` — struct; [source](../../lib/src/graph/source_progress.rs#L750).
- `drasi_lib::graph::source_progress::CommittedPublicationOwner` — struct; [source](../../lib/src/graph/source_progress.rs#L760).
- `drasi_lib::graph::source_progress::InputBoundary` — struct; [source](../../lib/src/graph/source_progress.rs#L160).
- `drasi_lib::graph::source_progress::InputPositionBinding` — struct; [source](../../lib/src/graph/source_progress.rs#L130).
- `drasi_lib::graph::source_progress::PortViewBinding` — struct; [source](../../lib/src/graph/source_progress.rs#L223).
- `drasi_lib::graph::source_progress::QuerySourceProgress` — struct; [source](../../lib/src/graph/source_progress.rs#L211).
- `drasi_lib::graph::source_progress::QuerySourceProgressResource` — struct; [source](../../lib/src/graph/source_progress.rs#L746).
- `drasi_lib::graph::source_progress::SourceProgressReader` — enum; [source](../../lib/src/graph/source_progress.rs#L34).
- `drasi_lib::graph::source_progress::VolatileWriter` — struct; [source](../../lib/src/graph/source_progress.rs#L171).
- `drasi_lib::graph::state_transfer::CurrentStateOptions` — struct; [source](../../lib/src/graph/state_transfer.rs#L54).
- `drasi_lib::graph::state_transfer::ReadResult` — type alias; [source](../../lib/src/graph/state_transfer.rs#L23).
- `drasi_lib::graph::state_transfer::Records` — type alias; [source](../../lib/src/graph/state_transfer.rs#L61).
- `drasi_lib::graph::state_transfer::SnapshotBatchLimits` — struct; [source](../../lib/src/graph/state_transfer.rs#L25).
- `drasi_lib::graph::state_transfer::SnapshotBatches` — struct; [source](../../lib/src/graph/state_transfer.rs#L63).
- `drasi_lib::graph::state_transfer::StateTransfer` — enum; [source](../../lib/src/graph/state_transfer.rs#L42).
- `drasi_lib::graph::state_transfer::file::DigestBytes` — type alias; [source](../../lib/src/graph/state_transfer/file.rs#L20).
- `drasi_lib::graph::state_transfer::file::FileTransfer` — struct; [source](../../lib/src/graph/state_transfer/file.rs#L60).
- `drasi_lib::graph::state_transfer::file::FileWriter` — struct; [source](../../lib/src/graph/state_transfer/file.rs#L70).
- `drasi_lib::graph::state_transfer::lane::Control` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L35).
- `drasi_lib::graph::state_transfer::lane::Import` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L312).
- `drasi_lib::graph::state_transfer::lane::Lane` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L401).
- `drasi_lib::graph::state_transfer::lane::Packet` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L84).
- `drasi_lib::graph::state_transfer::lane::Phase` — enum; [source](../../lib/src/graph/state_transfer/lane.rs#L78).
- `drasi_lib::graph::state_transfer::lane::PipeResult` — type alias; [source](../../lib/src/graph/state_transfer/lane.rs#L26).
- `drasi_lib::graph::state_transfer::lane::Receiver` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L318).
- `drasi_lib::graph::state_transfer::lane::Sender` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L91).
- `drasi_lib::graph::state_transfer::lane::Sending` — struct; [source](../../lib/src/graph/state_transfer/lane.rs#L72).
- `drasi_lib::graph::state_transfer::lane::Status` — enum; [source](../../lib/src/graph/state_transfer/lane.rs#L28).
- `drasi_lib::graph::time_merge::Buffered` — struct; [source](../../lib/src/graph/time_merge.rs#L112).
- `drasi_lib::graph::time_merge::Key` — type alias; [source](../../lib/src/graph/time_merge.rs#L108).
- `drasi_lib::graph::time_merge::LateEventPolicy` — enum; [source](../../lib/src/graph/time_merge.rs#L32).
- `drasi_lib::graph::time_merge::MergeWakeup` — struct; [source](../../lib/src/graph/time_merge.rs#L160).
- `drasi_lib::graph::time_merge::MutationGuard` — struct; [source](../../lib/src/graph/time_merge.rs#L702).
- `drasi_lib::graph::time_merge::Pending` — struct; [source](../../lib/src/graph/time_merge.rs#L129).
- `drasi_lib::graph::time_merge::Schedule` — struct; [source](../../lib/src/graph/time_merge.rs#L154).
- `drasi_lib::graph::time_merge::SourceState` — struct; [source](../../lib/src/graph/time_merge.rs#L119).
- `drasi_lib::graph::time_merge::SourceTimeMergeDefinition` — struct; [source](../../lib/src/graph/time_merge.rs#L45).
- `drasi_lib::graph::time_merge::SourceTimeMergeError` — enum; [source](../../lib/src/graph/time_merge.rs#L70).
- `drasi_lib::graph::time_merge::SourceTimeMergeSnapshot` — struct; [source](../../lib/src/graph/time_merge.rs#L93).
- `drasi_lib::graph::time_merge::SourceTimeMergeTransformer` — struct; [source](../../lib/src/graph/time_merge.rs#L183).
- `drasi_lib::graph::time_merge::State` — struct; [source](../../lib/src/graph/time_merge.rs#L135).
- `drasi_lib::graph::time_merge::factory::Recipe` — struct; [source](../../lib/src/graph/time_merge/factory.rs#L8).
- `drasi_lib::graph::time_merge::factory::SourceTimeMergeFactory` — struct; [source](../../lib/src/graph/time_merge/factory.rs#L51).
- `drasi_lib::graph::time_merge::recovery::Saved` — struct; [source](../../lib/src/graph/time_merge/recovery.rs#L9).
- `drasi_lib::graph::time_merge::storage::IndexConstruction` — type alias; [source](../../lib/src/graph/time_merge/storage.rs#L8).
- `drasi_lib::graph::time_merge::storage::SourceTimeMergeStorage` — struct; [source](../../lib/src/graph/time_merge/storage.rs#L37).
- `drasi_lib::graph::time_merge::storage::SourceTimeMergeStorageLease` — struct; [source](../../lib/src/graph/time_merge/storage.rs#L29).
- `drasi_lib::graph::time_merge::storage::StorageState` — struct; [source](../../lib/src/graph/time_merge/storage.rs#L11).
- `drasi_lib::graph::transaction_state::StepElements` — struct; [source](../../lib/src/graph/transaction_state.rs#L238).
- `drasi_lib::graph::transaction_state::TransactionContext` — struct; [source](../../lib/src/graph/transaction_state.rs#L68).
- `drasi_lib::graph::transaction_transformer::<local@1083>::Configuration` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L1083).
- `drasi_lib::graph::transaction_transformer::LinearTransaction` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L370).
- `drasi_lib::graph::transaction_transformer::Prepared` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L199).
- `drasi_lib::graph::transaction_transformer::RunGuard` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L353).
- `drasi_lib::graph::transaction_transformer::Step` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L191).
- `drasi_lib::graph::transaction_transformer::TransactionStepDefinition` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L59).
- `drasi_lib::graph::transaction_transformer::TransactionTransformer` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L754).
- `drasi_lib::graph::transaction_transformer::TransactionTransformerDefinition` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L147).
- `drasi_lib::graph::transaction_transformer::TransactionTransformerFactory` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L886).
- `drasi_lib::graph::transaction_transformer::TransactionWakeup` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L322).
- `drasi_lib::graph::transaction_transformer::TransactionalMiddlewareFactory` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L1067).
- `drasi_lib::graph::transaction_transformer::TransactionalTransformer` — trait; [source](../../lib/src/graph/transaction_transformer.rs#L36).
- `drasi_lib::graph::transaction_transformer::TransactionalTransformerFactory` — trait; [source](../../lib/src/graph/transaction_transformer.rs#L68).
- `drasi_lib::graph::transaction_transformer::TransactionalTransformerRegistry` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L80).
- `drasi_lib::graph::transaction_transformer::TransactionalTransformerRegistryResource` — struct; [source](../../lib/src/graph/transaction_transformer.rs#L145).
- `drasi_lib::indexes::config::StorageBackendRef` — enum; [source](../../lib/src/indexes/config.rs#L30).
- `drasi_lib::indexes::config::StorageBackendSpec` — enum; [source](../../lib/src/indexes/config.rs#L17).
- `drasi_lib::indexes::providers::IndexProviders` — struct; [source](../../lib/src/indexes/providers.rs#L31).
- `drasi_lib::indexes::providers::UnknownIndexProvider` — struct; [source](../../lib/src/indexes/providers.rs#L21).
- `drasi_lib::inspection::InspectionApi` — struct; [source](../../lib/src/inspection.rs#L48).
- `drasi_lib::lib_core::DrasiLib` — struct; [source](../../lib/src/lib_core.rs#L57).
- `drasi_lib::lib_core::ShutdownCompletion` — enum; [source](../../lib/src/lib_core.rs#L30).
- `drasi_lib::lib_core::ShutdownOutcome` — struct; [source](../../lib/src/lib_core.rs#L43).
- `drasi_lib::management::<local@101>::Visitor` — struct; [source](../../lib/src/management/mod.rs#L101).
- `drasi_lib::management::ComponentDefinition` — struct; [source](../../lib/src/management/mod.rs#L41).
- `drasi_lib::management::ComponentRemoval` — struct; [source](../../lib/src/management/mod.rs#L354).
- `drasi_lib::management::DesiredInstance` — struct; [source](../../lib/src/management/mod.rs#L78).
- `drasi_lib::management::ManagementOptions` — struct; [source](../../lib/src/management/mod.rs#L301).
- `drasi_lib::management::ManagementResourceResolver` — trait; [source](../../lib/src/management/mod.rs#L204).
- `drasi_lib::management::ManagementStatus` — struct; [source](../../lib/src/management/mod.rs#L319).
- `drasi_lib::management::NoManagementResources` — struct; [source](../../lib/src/management/mod.rs#L285).
- `drasi_lib::management::UnsupportedDesiredInstanceVersion` — struct; [source](../../lib/src/management/mod.rs#L65).
- `drasi_lib::management::authoring::ConfigurationRequest` — struct; [source](../../lib/src/management/authoring.rs#L23).
- `drasi_lib::management::authoring::NewComponentDefinition` — enum; [source](../../lib/src/management/authoring.rs#L8).
- `drasi_lib::management::memory::MemoryConfigStore` — struct; [source](../../lib/src/management/memory.rs#L19).
- `drasi_lib::management::memory::Session` — struct; [source](../../lib/src/management/memory.rs#L34).
- `drasi_lib::management::memory::State` — struct; [source](../../lib/src/management/memory.rs#L25).
- `drasi_lib::management::queries::QueryDefinition` — struct; [source](../../lib/src/management/queries.rs#L16).
- `drasi_lib::management::queries::QueryRecord` — struct; [source](../../lib/src/management/queries.rs#L29).
- `drasi_lib::management::runtime::AuthoringOperation` — enum; [source](../../lib/src/management/runtime.rs#L29).
- `drasi_lib::management::runtime::CloseProgress` — enum; [source](../../lib/src/management/runtime.rs#L118).
- `drasi_lib::management::runtime::Command` — enum; [source](../../lib/src/management/runtime.rs#L54).
- `drasi_lib::management::runtime::Driver` — struct; [source](../../lib/src/management/runtime.rs#L191).
- `drasi_lib::management::runtime::ManagedResource` — struct; [source](../../lib/src/management/runtime.rs#L224).
- `drasi_lib::management::runtime::Management` — struct; [source](../../lib/src/management/runtime.rs#L101).
- `drasi_lib::management::runtime::ManagementTask` — struct; [source](../../lib/src/management/runtime.rs#L112).
- `drasi_lib::management::runtime::PendingRealization` — struct; [source](../../lib/src/management/runtime.rs#L214).
- `drasi_lib::management::store::AcceptanceReceipt` — struct; [source](../../lib/src/management/store.rs#L59).
- `drasi_lib::management::store::AcceptedComponentCreation` — struct; [source](../../lib/src/management/store.rs#L77).
- `drasi_lib::management::store::AcceptedComponentIdentity` — struct; [source](../../lib/src/management/store.rs#L89).
- `drasi_lib::management::store::CommittedConfiguration` — struct; [source](../../lib/src/management/store.rs#L46).
- `drasi_lib::management::store::ComponentIdAllocation` — struct; [source](../../lib/src/management/store.rs#L99).
- `drasi_lib::management::store::ConfigurationSession` — trait; [source](../../lib/src/management/store.rs#L174).
- `drasi_lib::management::store::ConfigurationSnapshotSummary` — struct; [source](../../lib/src/management/store.rs#L109).
- `drasi_lib::management::store::ConfigurationStore` — trait; [source](../../lib/src/management/store.rs#L161).
- `drasi_lib::management::store::ConfigurationStoreGuarantees` — struct; [source](../../lib/src/management/store.rs#L15).
- `drasi_lib::management::store::ManagementError` — enum; [source](../../lib/src/management/store.rs#L119).
- `drasi_lib::management::transitions::PreparedRecoveryTransition` — struct; [source](../../lib/src/management/transitions.rs#L104).
- `drasi_lib::management::transitions::RecoveryRetirementAuthorization` — struct; [source](../../lib/src/management/transitions.rs#L29).
- `drasi_lib::management::transitions::RecoveryTransitionRequired` — struct; [source](../../lib/src/management/transitions.rs#L11).
- `drasi_lib::management::updates::AcceptedComponentUpdate` — struct; [source](../../lib/src/management/updates.rs#L27).
- `drasi_lib::management::updates::ComponentUpdateCompletion` — struct; [source](../../lib/src/management/updates.rs#L112).
- `drasi_lib::management::updates::ComponentUpdateDefinition` — enum; [source](../../lib/src/management/updates.rs#L12).
- `drasi_lib::managers::ReactionManager` — struct; [source](../../lib/src/managers.rs#L179).
- `drasi_lib::managers::SourceManager` — struct; [source](../../lib/src/managers.rs#L33).
- `drasi_lib::metrics::query_metrics::QueryOperationTimer` — struct; [source](../../lib/src/metrics/query_metrics.rs#L22).
- `drasi_lib::metrics::query_metrics::QueryOutputMetrics` — struct; [source](../../lib/src/metrics/query_metrics.rs#L56).
- `drasi_lib::metrics::query_metrics::QueryOutputMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L166).
- `drasi_lib::metrics::query_metrics::QueryProgressMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L37).
- `drasi_lib::observability::bootstrap::BootstrapTrace` — struct; [source](../../lib/src/observability/bootstrap.rs#L21).
- `drasi_lib::observability::bootstrap::CurrentGuard` — struct; [source](../../lib/src/observability/bootstrap.rs#L34).
- `drasi_lib::observability::bootstrap::SnapshotRead` — struct; [source](../../lib/src/observability/bootstrap.rs#L130).
- `drasi_lib::observability::bootstrap::State` — struct; [source](../../lib/src/observability/bootstrap.rs#L16).
- `drasi_lib::observability::component_log::ComponentLogBinding` — struct; [source](../../lib/src/observability/component_log.rs#L276).
- `drasi_lib::observability::component_log::ComponentLogChannel` — struct; [source](../../lib/src/observability/component_log.rs#L222).
- `drasi_lib::observability::component_log::ComponentLogKey` — struct; [source](../../lib/src/observability/component_log.rs#L76).
- `drasi_lib::observability::component_log::ComponentLogRegistry` — struct; [source](../../lib/src/observability/component_log.rs#L262).
- `drasi_lib::observability::component_log::LogLevel` — enum; [source](../../lib/src/observability/component_log.rs#L120).
- `drasi_lib::observability::component_log::LogMessage` — struct; [source](../../lib/src/observability/component_log.rs#L164).
- `drasi_lib::observability::component_log::LogMetadata` — struct; [source](../../lib/src/observability/component_log.rs#L150).
- `drasi_lib::observability::detail_metrics::CheckpointState` — struct; [source](../../lib/src/observability/detail_metrics.rs#L210).
- `drasi_lib::observability::detail_metrics::ProgressState` — struct; [source](../../lib/src/observability/detail_metrics.rs#L157).
- `drasi_lib::observability::detail_metrics::QueryEpoch` — struct; [source](../../lib/src/observability/detail_metrics.rs#L144).
- `drasi_lib::observability::detail_metrics::QueryHead` — struct; [source](../../lib/src/observability/detail_metrics.rs#L151).
- `drasi_lib::observability::detail_metrics::QueryMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L36).
- `drasi_lib::observability::detail_metrics::QueryPhase` — enum; [source](../../lib/src/observability/detail_metrics.rs#L12).
- `drasi_lib::observability::detail_metrics::QueryProgressObservations` — struct; [source](../../lib/src/observability/detail_metrics.rs#L163).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptionMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L218).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptions` — type alias; [source](../../lib/src/observability/detail_metrics.rs#L335).
- `drasi_lib::observability::event_history::ComponentEventChannel` — struct; [source](../../lib/src/observability/event_history.rs#L35).
- `drasi_lib::observability::event_history::ComponentEventHistory` — struct; [source](../../lib/src/observability/event_history.rs#L83).
- `drasi_lib::observability::handled_branch::HandledBranchObservation` — struct; [source](../../lib/src/observability/handled_branch.rs#L18).
- `drasi_lib::observability::log_runtime::Command` — enum; [source](../../lib/src/observability/log_runtime.rs#L138).
- `drasi_lib::observability::log_runtime::ComponentLogRuntime` — struct; [source](../../lib/src/observability/log_runtime.rs#L226).
- `drasi_lib::observability::log_runtime::FilterError` — type alias; [source](../../lib/src/observability/log_runtime.rs#L21).
- `drasi_lib::observability::log_runtime::LogCaptureLosses` — struct; [source](../../lib/src/observability/log_runtime.rs#L144).
- `drasi_lib::observability::log_runtime::LogPolicy` — struct; [source](../../lib/src/observability/log_runtime.rs#L57).
- `drasi_lib::observability::log_runtime::LoggingError` — enum; [source](../../lib/src/observability/log_runtime.rs#L26).
- `drasi_lib::observability::log_runtime::LoggingResult` — type alias; [source](../../lib/src/observability/log_runtime.rs#L55).
- `drasi_lib::observability::log_runtime::RuntimeInner` — struct; [source](../../lib/src/observability/log_runtime.rs#L150).
- `drasi_lib::observability::operations::BindingState` — struct; [source](../../lib/src/observability/operations.rs#L265).
- `drasi_lib::observability::operations::ComponentObservations` — struct; [source](../../lib/src/observability/operations.rs#L247).
- `drasi_lib::observability::operations::CurrentGuard` — struct; [source](../../lib/src/observability/operations.rs#L274).
- `drasi_lib::observability::operations::ObservedOperation` — enum; [source](../../lib/src/observability/operations.rs#L21).
- `drasi_lib::observability::operations::OperationFields` — struct; [source](../../lib/src/observability/operations.rs#L223).
- `drasi_lib::observability::operations::OperationMetrics` — struct; [source](../../lib/src/observability/operations.rs#L240).
- `drasi_lib::observability::operations::OperationObservation` — struct; [source](../../lib/src/observability/operations.rs#L1063).
- `drasi_lib::observability::operations::QueryProcessingPhase` — enum; [source](../../lib/src/observability/operations.rs#L52).
- `drasi_lib::observability::plugin_spans::<local@328>::Exit` — struct; [source](../../lib/src/observability/plugin_spans.rs#L328).
- `drasi_lib::observability::plugin_spans::<local@365>::Processing` — struct; [source](../../lib/src/observability/plugin_spans.rs#L365).
- `drasi_lib::observability::plugin_spans::Owner` — struct; [source](../../lib/src/observability/plugin_spans.rs#L103).
- `drasi_lib::observability::plugin_spans::Pending` — struct; [source](../../lib/src/observability/plugin_spans.rs#L76).
- `drasi_lib::observability::plugin_spans::PluginSpanCollector` — struct; [source](../../lib/src/observability/plugin_spans.rs#L121).
- `drasi_lib::observability::plugin_spans::PluginTelemetryError` — enum; [source](../../lib/src/observability/plugin_spans.rs#L20).
- `drasi_lib::observability::plugin_spans::Queue` — struct; [source](../../lib/src/observability/plugin_spans.rs#L40).
- `drasi_lib::observability::plugin_spans::Reservation` — struct; [source](../../lib/src/observability/plugin_spans.rs#L55).
- `drasi_lib::observability::plugin_spans::Result` — type alias; [source](../../lib/src/observability/plugin_spans.rs#L38).
- `drasi_lib::observability::plugin_spans::State` — struct; [source](../../lib/src/observability/plugin_spans.rs#L47).
- `drasi_lib::observability::plugin_telemetry::RuntimePluginTelemetry` — struct; [source](../../lib/src/observability/plugin_telemetry.rs#L80).
- `drasi_lib::observability::query_transaction::CausalContext` — struct; [source](../../lib/src/observability/query_transaction.rs#L33).
- `drasi_lib::observability::query_transaction::CurrentGuard` — struct; [source](../../lib/src/observability/query_transaction.rs#L106).
- `drasi_lib::observability::query_transaction::CurrentRootGuard` — struct; [source](../../lib/src/observability/query_transaction.rs#L98).
- `drasi_lib::observability::query_transaction::QueryRoot` — struct; [source](../../lib/src/observability/query_transaction.rs#L38).
- `drasi_lib::observability::query_transaction::QueryTransactionObserver` — struct; [source](../../lib/src/observability/query_transaction.rs#L180).
- `drasi_lib::observability::query_transaction::QueryTransactionScope` — struct; [source](../../lib/src/observability/query_transaction.rs#L18).
- `drasi_lib::observability::query_transaction::RuntimeQueryObservation` — struct; [source](../../lib/src/observability/query_transaction.rs#L256).
- `drasi_lib::observability::query_transaction::TransactionScope` — struct; [source](../../lib/src/observability/query_transaction.rs#L23).
- `drasi_lib::observability::query_transaction::UnarmedObservation` — struct; [source](../../lib/src/observability/query_transaction.rs#L184).
- `drasi_lib::observability::queues::QueueBinding` — struct; [source](../../lib/src/observability/queues.rs#L35).
- `drasi_lib::observability::queues::QueueObservations` — struct; [source](../../lib/src/observability/queues.rs#L9).
- `drasi_lib::observability::queues::State` — struct; [source](../../lib/src/observability/queues.rs#L16).
- `drasi_lib::observability::telemetry::ComponentNames` — struct; [source](../../lib/src/observability/telemetry.rs#L171).
- `drasi_lib::observability::telemetry::GraphTelemetry` — struct; [source](../../lib/src/observability/telemetry.rs#L156).
- `drasi_lib::observability::telemetry::RuntimeObservability` — struct; [source](../../lib/src/observability/telemetry.rs#L24).
- `drasi_lib::observability::telemetry::TelemetryOptions` — struct; [source](../../lib/src/observability/telemetry.rs#L30).
- `drasi_lib::observability::tracing_layer::ComponentInfo` — struct; [source](../../lib/src/observability/tracing_layer.rs#L215).
- `drasi_lib::observability::tracing_layer::ComponentInfoVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L241).
- `drasi_lib::observability::tracing_layer::ComponentLogFilter` — struct; [source](../../lib/src/observability/tracing_layer.rs#L79).
- `drasi_lib::observability::tracing_layer::ComponentLogLayer` — struct; [source](../../lib/src/observability/tracing_layer.rs#L62).
- `drasi_lib::observability::tracing_layer::ComponentSpanContext` — enum; [source](../../lib/src/observability/tracing_layer.rs#L223).
- `drasi_lib::observability::tracing_layer::MessageVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L299).
- `drasi_lib::observability::worker::InputProgress` — struct; [source](../../lib/src/observability/worker.rs#L207).
- `drasi_lib::observability::worker::ReactionInput` — struct; [source](../../lib/src/observability/worker.rs#L214).
- `drasi_lib::observability::worker::ReactionWork` — struct; [source](../../lib/src/observability/worker.rs#L153).
- `drasi_lib::observability::worker::WorkerObservation` — struct; [source](../../lib/src/observability/worker.rs#L144).
- `drasi_lib::observability::worker::WorkerTelemetry` — struct; [source](../../lib/src/observability/worker.rs#L17).
- `drasi_lib::queries::label_extractor::DefaultQueryConfig` — struct; [source](../../lib/src/queries/label_extractor.rs#L29).
- `drasi_lib::queries::label_extractor::LabelExtractor` — struct; [source](../../lib/src/queries/label_extractor.rs#L47).
- `drasi_lib::queries::label_extractor::QueryLabels` — struct; [source](../../lib/src/queries/label_extractor.rs#L140).
- `drasi_lib::queries::manager::QueryManager` — struct; [source](../../lib/src/queries/manager.rs#L30).
- `drasi_lib::queries::traits::Query` — trait; [source](../../lib/src/queries/traits.rs#L26).
- `drasi_lib::query_results::ChangeMessage` — struct; [source](../../lib/src/query_results.rs#L31).
- `drasi_lib::query_results::ChangeReceiver` — trait; [source](../../lib/src/query_results.rs#L51).
- `drasi_lib::query_results::FetchError` — enum; [source](../../lib/src/query_results.rs#L114).
- `drasi_lib::query_results::KeyedSnapshotRow` — struct; [source](../../lib/src/query_results.rs#L76).
- `drasi_lib::query_results::OutboxGap` — struct; [source](../../lib/src/query_results.rs#L100).
- `drasi_lib::query_results::OutboxResponse` — struct; [source](../../lib/src/query_results.rs#L210).
- `drasi_lib::query_results::OutboxStream` — struct; [source](../../lib/src/query_results.rs#L314).
- `drasi_lib::query_results::QueryResultSubscription` — struct; [source](../../lib/src/query_results.rs#L148).
- `drasi_lib::query_results::QuerySubscriptionResponse` — struct; [source](../../lib/src/query_results.rs#L66).
- `drasi_lib::query_results::SnapshotResponse` — struct; [source](../../lib/src/query_results.rs#L132).
- `drasi_lib::query_results::SnapshotStream` — struct; [source](../../lib/src/query_results.rs#L234).
- `drasi_lib::state_guard::StateGuard` — struct; [source](../../lib/src/state_guard.rs#L24).
- `drasi_lib::test_support::ControlInner` — struct; [source](../../lib/src/test_support.rs#L64); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::ControlState` — struct; [source](../../lib/src/test_support.rs#L74); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::DrainReport` — struct; [source](../../lib/src/test_support.rs#L35); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::FailureObserver` — struct; [source](../../lib/src/test_support.rs#L278); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::PendingRequest` — struct; [source](../../lib/src/test_support.rs#L273); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestControl` — struct; [source](../../lib/src/test_support.rs#L54); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestSession` — struct; [source](../../lib/src/test_support.rs#L327); conditional: `cfg (feature = "test-support")`.
- `drasi_query_common::configuration::QueryExecutionSettingsExt` — trait; [source](../../components/query-common/src/configuration.rs#L42).
- `drasi_query_common::configuration::QueryInputScopes` — type alias; [source](../../components/query-common/src/configuration.rs#L125).
- `drasi_query_common::definition::ContinuousQueryDefinition` — struct; [source](../../components/query-common/src/definition.rs#L23).
- `drasi_query_common::execution::PreparedQueryInput` — struct; [source](../../components/query-common/src/execution.rs#L20).
- `drasi_query_common::execution::QueryOperation` — struct; [source](../../components/query-common/src/execution.rs#L62).
- `drasi_query_common::publication::QueryPublicationCheckpoint` — enum; [source](../../components/query-common/src/publication.rs#L12).
- `drasi_query_common::publication::QueryResetMarker` — struct; [source](../../components/query-common/src/publication.rs#L49).
- `drasi_query_common::query_output::QueryOutputProvider` — struct; [source](../../components/query-common/src/query_output.rs#L32).
- `drasi_query_common::query_output::ReadResult` — type alias; [source](../../components/query-common/src/query_output.rs#L27).
- `drasi_query_common::query_state::QueryOutputHead` — struct; [source](../../components/query-common/src/query_state.rs#L390).
- `drasi_query_common::query_state::QueryOutputOwner` — struct; [source](../../components/query-common/src/query_state.rs#L235).
- `drasi_query_common::query_state::QueryOutputState` — struct; [source](../../components/query-common/src/query_state.rs#L34).
- `drasi_query_common::query_state::QueryPublicationGuard` — struct; [source](../../components/query-common/src/query_state.rs#L499).
- `drasi_query_common::query_state::QueryResults` — struct; [source](../../components/query-common/src/query_state.rs#L222).

## Namespace LOC inventory

The interactive companion colors these same **exclusive** namespace totals. Child namespaces are not double-counted.

| Namespace | Code lines | Named types |
|---|---:|---:|
| `drasi_contracts` | 122 | 0 |
| `drasi_contracts::admission_messages` | 84 | 5 |
| `drasi_contracts::binary_codec` | 626 | 15 |
| `drasi_contracts::bootstrap` | 84 | 6 |
| `drasi_contracts::bootstrap_session` | 537 | 11 |
| `drasi_contracts::codec` | 477 | 13 |
| `drasi_contracts::component_data` | 136 | 6 |
| `drasi_contracts::component_reference` | 37 | 1 |
| `drasi_contracts::component_state` | 75 | 3 |
| `drasi_contracts::component_update` | 21 | 3 |
| `drasi_contracts::configuration_constraint` | 282 | 2 |
| `drasi_contracts::data` | 499 | 20 |
| `drasi_contracts::delivery` | 436 | 9 |
| `drasi_contracts::delivery_failure` | 99 | 3 |
| `drasi_contracts::description` | 698 | 25 |
| `drasi_contracts::element_image` | 175 | 2 |
| `drasi_contracts::element_patch` | 159 | 3 |
| `drasi_contracts::envelope` | 369 | 9 |
| `drasi_contracts::error` | 140 | 3 |
| `drasi_contracts::exchange` | 202 | 7 |
| `drasi_contracts::failure_kind` | 98 | 2 |
| `drasi_contracts::graph_codec` | 687 | 7 |
| `drasi_contracts::graph_codec::result_change` | 115 | 1 |
| `drasi_contracts::graph_codec::result_node` | 203 | 4 |
| `drasi_contracts::graph_view` | 677 | 12 |
| `drasi_contracts::identity` | 102 | 4 |
| `drasi_contracts::input_position` | 36 | 2 |
| `drasi_contracts::internal` | 2 | 0 |
| `drasi_contracts::internal::change` | 80 | 3 |
| `drasi_contracts::internal::change::context` | 27 | 0 |
| `drasi_contracts::internal::typed_change` | 627 | 22 |
| `drasi_contracts::internal::typed_change::adapters` | 677 | 2 |
| `drasi_contracts::internal::typed_change::canonical` | 623 | 3 |
| `drasi_contracts::lifecycle` | 314 | 10 |
| `drasi_contracts::output_follow` | 309 | 10 |
| `drasi_contracts::output_identity` | 254 | 3 |
| `drasi_contracts::output_read` | 564 | 16 |
| `drasi_contracts::pause` | 207 | 4 |
| `drasi_contracts::port_formats` | 210 | 4 |
| `drasi_contracts::ports` | 352 | 9 |
| `drasi_contracts::primary_ports` | 81 | 1 |
| `drasi_contracts::producer_identity` | 225 | 2 |
| `drasi_contracts::progress` | 114 | 5 |
| `drasi_contracts::query_codec` | 854 | 11 |
| `drasi_contracts::query_configuration` | 143 | 5 |
| `drasi_contracts::query_identity` | 182 | 3 |
| `drasi_contracts::query_joins` | 52 | 2 |
| `drasi_contracts::query_read` | 126 | 4 |
| `drasi_contracts::query_recovery` | 111 | 8 |
| `drasi_contracts::reconnect` | 204 | 5 |
| `drasi_contracts::scheduling` | 174 | 9 |
| `drasi_contracts::secret` | 30 | 1 |
| `drasi_contracts::snapshot` | 8 | 1 |
| `drasi_contracts::snapshot_consumer` | 6 | 1 |
| `drasi_contracts::source_failure` | 64 | 1 |
| `drasi_contracts::source_schema` | 6 | 1 |
| `drasi_contracts::source_transaction` | 719 | 16 |
| `drasi_contracts::source_transaction::hex` | 30 | 0 |
| `drasi_contracts::table_key` | 7 | 1 |
| `drasi_contracts::telemetry` | 441 | 11 |
| `drasi_contracts::telemetry::catalogue` | 221 | 5 |
| `drasi_contracts::telemetry::execution` | 265 | 4 |
| `drasi_contracts::telemetry::execution_scope` | 267 | 6 |
| `drasi_contracts::telemetry::facade` | 151 | 4 |
| `drasi_contracts::telemetry::handled_branch` | 492 | 15 |
| `drasi_contracts::telemetry::lifetime` | 200 | 8 |
| `drasi_contracts::telemetry::otel` | 167 | 3 |
| `drasi_contracts::telemetry::otel_completed` | 240 | 2 |
| `drasi_contracts::telemetry::plugin` | 145 | 4 |
| `drasi_contracts::telemetry::query` | 107 | 7 |
| `drasi_contracts::telemetry::records` | 526 | 21 |
| `drasi_contracts::telemetry::registration` | 333 | 7 |
| `drasi_contracts::telemetry::scoped_metrics` | 385 | 12 |
| `drasi_contracts::workers` | 314 | 6 |
| `drasi_contracts::workers::snapshot` | 140 | 2 |
| `drasi_contracts::workers::stop` | 62 | 3 |
| `drasi_core` | 22 | 0 |
| `drasi_core::evaluation` | 12 | 0 |
| `drasi_core::evaluation::context` | 157 | 3 |
| `drasi_core::evaluation::expressions` | 2199 | 2 |
| `drasi_core::evaluation::functions` | 132 | 6 |
| `drasi_core::evaluation::functions::aggregation` | 45 | 2 |
| `drasi_core::evaluation::functions::aggregation::avg` | 178 | 1 |
| `drasi_core::evaluation::functions::aggregation::collect` | 84 | 1 |
| `drasi_core::evaluation::functions::aggregation::count` | 87 | 1 |
| `drasi_core::evaluation::functions::aggregation::extremum` | 247 | 3 |
| `drasi_core::evaluation::functions::aggregation::last` | 76 | 1 |
| `drasi_core::evaluation::functions::aggregation::lazy_sorted_set` | 102 | 3 |
| `drasi_core::evaluation::functions::aggregation::linear_gradient` | 199 | 1 |
| `drasi_core::evaluation::functions::aggregation::sum` | 140 | 1 |
| `drasi_core::evaluation::functions::context_mutators` | 21 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar` | 22 | 0 |
| `drasi_core::evaluation::functions::cypher_scalar::char_length` | 25 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::coalesce` | 23 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::head` | 30 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::is_empty` | 27 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::last` | 30 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::null_if` | 25 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::size` | 26 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::timestamp` | 34 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::to_boolean` | 68 | 2 |
| `drasi_core::evaluation::functions::cypher_scalar::to_float` | 75 | 2 |
| `drasi_core::evaluation::functions::cypher_scalar::to_integer` | 91 | 2 |
| `drasi_core::evaluation::functions::drasi` | 6 | 0 |
| `drasi_core::evaluation::functions::drasi::max` | 47 | 1 |
| `drasi_core::evaluation::functions::drasi::min` | 47 | 1 |
| `drasi_core::evaluation::functions::drasi::stdevp` | 66 | 1 |
| `drasi_core::evaluation::functions::future` | 88 | 1 |
| `drasi_core::evaluation::functions::future::awaiting` | 23 | 1 |
| `drasi_core::evaluation::functions::future::future_element` | 88 | 1 |
| `drasi_core::evaluation::functions::future::previous_distinct_value` | 118 | 1 |
| `drasi_core::evaluation::functions::future::previous_value` | 116 | 1 |
| `drasi_core::evaluation::functions::future::sliding_window` | 176 | 1 |
| `drasi_core::evaluation::functions::future::state_codec` | 348 | 2 |
| `drasi_core::evaluation::functions::future::true_for` | 208 | 1 |
| `drasi_core::evaluation::functions::future::true_later` | 81 | 1 |
| `drasi_core::evaluation::functions::future::true_now_or_later` | 84 | 1 |
| `drasi_core::evaluation::functions::future::true_until` | 112 | 1 |
| `drasi_core::evaluation::functions::list` | 12 | 0 |
| `drasi_core::evaluation::functions::list::distinct` | 35 | 1 |
| `drasi_core::evaluation::functions::list::index_of` | 32 | 1 |
| `drasi_core::evaluation::functions::list::insert` | 41 | 1 |
| `drasi_core::evaluation::functions::list::range` | 75 | 1 |
| `drasi_core::evaluation::functions::list::reduce` | 76 | 1 |
| `drasi_core::evaluation::functions::list::tail` | 30 | 1 |
| `drasi_core::evaluation::functions::metadata` | 55 | 2 |
| `drasi_core::evaluation::functions::numeric` | 17 | 2 |
| `drasi_core::evaluation::functions::numeric::abs` | 36 | 1 |
| `drasi_core::evaluation::functions::numeric::numeric_round` | 378 | 1 |
| `drasi_core::evaluation::functions::numeric::random` | 26 | 1 |
| `drasi_core::evaluation::functions::numeric::sign` | 50 | 1 |
| `drasi_core::evaluation::functions::past` | 174 | 3 |
| `drasi_core::evaluation::functions::temporal_duration` | 6 | 0 |
| `drasi_core::evaluation::functions::temporal_duration::temporal_duration` | 917 | 5 |
| `drasi_core::evaluation::functions::temporal_instant` | 10 | 0 |
| `drasi_core::evaluation::functions::temporal_instant::temporal_instant` | 1932 | 9 |
| `drasi_core::evaluation::functions::text` | 1 | 0 |
| `drasi_core::evaluation::functions::text::text` | 475 | 14 |
| `drasi_core::evaluation::functions::trigonometric` | 23 | 5 |
| `drasi_core::evaluation::functions::trigonometric::pi` | 22 | 1 |
| `drasi_core::evaluation::functions::unary_float` | 49 | 0 |
| `drasi_core::evaluation::instant_query_clock` | 28 | 1 |
| `drasi_core::evaluation::parts` | 757 | 1 |
| `drasi_core::evaluation::temporal_constants` | 1 | 0 |
| `drasi_core::evaluation::variable_value` | 1 | 0 |
| `drasi_core::graph` | 58 | 3 |
| `drasi_core::graph::group_outbox` | 90 | 1 |
| `drasi_core::graph::indexes` | 225 | 5 |
| `drasi_core::graph::io_scope` | 189 | 6 |
| `drasi_core::graph::observation` | 47 | 3 |
| `drasi_core::graph::operation` | 368 | 4 |
| `drasi_core::graph::query_adapter` | 407 | 3 |
| `drasi_core::graph::scoped_index` | 312 | 1 |
| `drasi_core::graph::scoped_index::output` | 302 | 0 |
| `drasi_core::graph::transaction` | 45 | 2 |
| `drasi_core::graph::transaction_group` | 500 | 10 |
| `drasi_core::hashing` | 13 | 0 |
| `drasi_core::hashing::fnv` | 23 | 1 |
| `drasi_core::hashing::fx` | 108 | 2 |
| `drasi_core::hashing::spooky` | 380 | 1 |
| `drasi_core::in_memory_index` | 6 | 0 |
| `drasi_core::in_memory_index::in_memory_checkpoint_store` | 145 | 2 |
| `drasi_core::in_memory_index::in_memory_element_index` | 624 | 2 |
| `drasi_core::in_memory_index::in_memory_future_queue` | 135 | 2 |
| `drasi_core::in_memory_index::in_memory_live_results_writer` | 62 | 1 |
| `drasi_core::in_memory_index::in_memory_outbox_writer` | 135 | 1 |
| `drasi_core::in_memory_index::in_memory_result_index` | 165 | 1 |
| `drasi_core::index_cache` | 4 | 0 |
| `drasi_core::index_cache::cached_element_index` | 245 | 1 |
| `drasi_core::index_cache::cached_result_index` | 148 | 1 |
| `drasi_core::index_cache::lru` | 66 | 1 |
| `drasi_core::index_cache::shadowed_future_queue` | 98 | 2 |
| `drasi_core::interface` | 53 | 1 |
| `drasi_core::interface::durability` | 1 | 0 |
| `drasi_core::interface::index_backend` | 53 | 2 |
| `drasi_core::interface::query_clock` | 5 | 1 |
| `drasi_core::middleware` | 135 | 5 |
| `drasi_core::models` | 1 | 0 |
| `drasi_core::path_solver` | 457 | 4 |
| `drasi_core::path_solver::match_path` | 1 | 0 |
| `drasi_core::path_solver::solution` | 152 | 2 |
| `drasi_core::query` | 11 | 0 |
| `drasi_core::query::auto_future_queue_consumer` | 65 | 1 |
| `drasi_core::query::continuous_query` | 210 | 2 |
| `drasi_core::query::evaluator` | 898 | 5 |
| `drasi_core::query::query_builder` | 233 | 1 |
| `drasi_core::query::transaction_projection` | 178 | 2 |
| `drasi_core_types` | 24 | 0 |
| `drasi_core_types::component_identity` | 180 | 4 |
| `drasi_core_types::data_value` | 471 | 5 |
| `drasi_core_types::evaluation` | 198 | 3 |
| `drasi_core_types::evaluation::context` | 3 | 0 |
| `drasi_core_types::evaluation::temporal_constants` | 22 | 0 |
| `drasi_core_types::evaluation::variable_value` | 439 | 3 |
| `drasi_core_types::evaluation::variable_value::de` | 19 | 0 |
| `drasi_core_types::evaluation::variable_value::duration` | 61 | 1 |
| `drasi_core_types::evaluation::variable_value::float` | 181 | 2 |
| `drasi_core_types::evaluation::variable_value::from` | 169 | 0 |
| `drasi_core_types::evaluation::variable_value::index` | 111 | 2 |
| `drasi_core_types::evaluation::variable_value::index::private` | 7 | 1 |
| `drasi_core_types::evaluation::variable_value::integer` | 225 | 3 |
| `drasi_core_types::evaluation::variable_value::partial_eq` | 313 | 0 |
| `drasi_core_types::evaluation::variable_value::ser` | 60 | 0 |
| `drasi_core_types::evaluation::variable_value::zoned_datetime` | 115 | 1 |
| `drasi_core_types::evaluation::variable_value::zoned_time` | 35 | 1 |
| `drasi_core_types::interface` | 87 | 1 |
| `drasi_core_types::interface::checkpoint` | 14 | 1 |
| `drasi_core_types::interface::checkpoint_store` | 58 | 1 |
| `drasi_core_types::interface::durability` | 85 | 4 |
| `drasi_core_types::interface::element_index` | 79 | 6 |
| `drasi_core_types::interface::future_queue` | 36 | 3 |
| `drasi_core_types::interface::future_reference` | 9 | 1 |
| `drasi_core_types::interface::index_set` | 20 | 1 |
| `drasi_core_types::interface::live_results_writer` | 30 | 2 |
| `drasi_core_types::interface::middleware_error` | 21 | 2 |
| `drasi_core_types::interface::outbox_writer` | 77 | 2 |
| `drasi_core_types::interface::result_index` | 189 | 9 |
| `drasi_core_types::interface::session_control` | 49 | 3 |
| `drasi_core_types::interface::source_middleware` | 19 | 2 |
| `drasi_core_types::models` | 119 | 8 |
| `drasi_core_types::models::change_ordering` | 7 | 1 |
| `drasi_core_types::models::element` | 188 | 4 |
| `drasi_core_types::models::element_value` | 419 | 3 |
| `drasi_core_types::models::element_value::float_image` | 42 | 2 |
| `drasi_core_types::models::source_change` | 100 | 2 |
| `drasi_core_types::models::timestamp_range` | 39 | 2 |
| `drasi_core_types::profiling` | 103 | 1 |
| `drasi_core_types::query` | 78 | 2 |
| `drasi_core_types::query::match_path` | 237 | 3 |
| `drasi_core_types::schema` | 181 | 8 |
| `drasi_core_types::storage_identity` | 230 | 4 |
| `drasi_core_types::sync` | 38 | 3 |
| `drasi_lib` | 70 | 0 |
| `drasi_lib::application` | 10 | 0 |
| `drasi_lib::application::bootstrap` | 154 | 2 |
| `drasi_lib::application::handle` | 100 | 1 |
| `drasi_lib::application::property_builder` | 46 | 1 |
| `drasi_lib::application::reaction` | 256 | 5 |
| `drasi_lib::application::source` | 207 | 3 |
| `drasi_lib::builder` | 500 | 2 |
| `drasi_lib::channels` | 5 | 0 |
| `drasi_lib::channels::events` | 4 | 0 |
| `drasi_lib::component_events` | 25 | 4 |
| `drasi_lib::component_graph` | 6 | 0 |
| `drasi_lib::component_graph::graph` | 105 | 1 |
| `drasi_lib::component_graph::node` | 50 | 4 |
| `drasi_lib::component_graph::wait` | 45 | 0 |
| `drasi_lib::component_ops` | 70 | 0 |
| `drasi_lib::config` | 19 | 0 |
| `drasi_lib::config::input` | 143 | 3 |
| `drasi_lib::config::recovery` | 8 | 1 |
| `drasi_lib::config::runtime` | 150 | 5 |
| `drasi_lib::config::schema` | 426 | 7 |
| `drasi_lib::config::snapshot` | 47 | 5 |
| `drasi_lib::error` | 203 | 7 |
| `drasi_lib::graph` | 299 | 0 |
| `drasi_lib::graph::binary_codec` | 1 | 0 |
| `drasi_lib::graph::bootstrap_ports` | 364 | 11 |
| `drasi_lib::graph::bootstrap_window` | 256 | 6 |
| `drasi_lib::graph::bounded_pipe` | 480 | 15 |
| `drasi_lib::graph::broadcast_pipe` | 219 | 7 |
| `drasi_lib::graph::codec` | 1 | 0 |
| `drasi_lib::graph::component` | 170 | 10 |
| `drasi_lib::graph::component_state` | 241 | 3 |
| `drasi_lib::graph::components` | 217 | 3 |
| `drasi_lib::graph::composite_bootstrap` | 792 | 13 |
| `drasi_lib::graph::consumer_recovery` | 1351 | 15 |
| `drasi_lib::graph::control` | 751 | 13 |
| `drasi_lib::graph::creation` | 92 | 1 |
| `drasi_lib::graph::data` | 1 | 0 |
| `drasi_lib::graph::delivery` | 590 | 11 |
| `drasi_lib::graph::delivery::retirement` | 108 | 4 |
| `drasi_lib::graph::engine` | 3630 | 23 |
| `drasi_lib::graph::engine::addition` | 1129 | 4 |
| `drasi_lib::graph::engine::configuration` | 99 | 2 |
| `drasi_lib::graph::engine::controller` | 8554 | 30 |
| `drasi_lib::graph::engine::controller::reconcile` | 4310 | 5 |
| `drasi_lib::graph::engine::edge_delivery` | 716 | 8 |
| `drasi_lib::graph::engine::execution` | 348 | 6 |
| `drasi_lib::graph::engine::identity` | 230 | 1 |
| `drasi_lib::graph::engine::input_progress` | 262 | 4 |
| `drasi_lib::graph::engine::port_progress` | 1154 | 12 |
| `drasi_lib::graph::engine::position_binding` | 180 | 0 |
| `drasi_lib::graph::engine::reaction_batching` | 693 | 4 |
| `drasi_lib::graph::engine::reaction_delivery` | 184 | 3 |
| `drasi_lib::graph::engine::recovery` | 566 | 1 |
| `drasi_lib::graph::engine::registry` | 337 | 2 |
| `drasi_lib::graph::engine::resource_tasks` | 545 | 6 |
| `drasi_lib::graph::engine::resources` | 463 | 0 |
| `drasi_lib::graph::engine::retirement` | 171 | 2 |
| `drasi_lib::graph::engine::specification` | 1215 | 28 |
| `drasi_lib::graph::engine::state_lane` | 262 | 2 |
| `drasi_lib::graph::engine::topology` | 923 | 8 |
| `drasi_lib::graph::entities` | 514 | 14 |
| `drasi_lib::graph::envelope` | 1 | 0 |
| `drasi_lib::graph::error` | 1 | 0 |
| `drasi_lib::graph::factories` | 32 | 0 |
| `drasi_lib::graph::feedback` | 166 | 3 |
| `drasi_lib::graph::graph_bootstrap` | 2266 | 22 |
| `drasi_lib::graph::graph_codec` | 2 | 0 |
| `drasi_lib::graph::hooks` | 251 | 7 |
| `drasi_lib::graph::inspection` | 707 | 8 |
| `drasi_lib::graph::instance` | 977 | 13 |
| `drasi_lib::graph::instance_ops` | 404 | 1 |
| `drasi_lib::graph::inventory` | 139 | 6 |
| `drasi_lib::graph::journal_budget` | 67 | 2 |
| `drasi_lib::graph::lifecycle` | 862 | 44 |
| `drasi_lib::graph::middleware` | 917 | 5 |
| `drasi_lib::graph::middleware_recovery` | 937 | 9 |
| `drasi_lib::graph::ordered_heap` | 171 | 5 |
| `drasi_lib::graph::output_bindings` | 384 | 8 |
| `drasi_lib::graph::output_bootstrap` | 275 | 4 |
| `drasi_lib::graph::output_catalogue` | 900 | 12 |
| `drasi_lib::graph::output_catalogue::projection` | 187 | 2 |
| `drasi_lib::graph::output_identity` | 2 | 0 |
| `drasi_lib::graph::pipe` | 242 | 13 |
| `drasi_lib::graph::pipe::batching` | 80 | 1 |
| `drasi_lib::graph::pipe_metrics` | 54 | 2 |
| `drasi_lib::graph::pipeline` | 859 | 3 |
| `drasi_lib::graph::ports` | 1 | 0 |
| `drasi_lib::graph::producer_progress` | 543 | 4 |
| `drasi_lib::graph::qos_pipe` | 2124 | 22 |
| `drasi_lib::graph::qos_pipe::admission` | 553 | 5 |
| `drasi_lib::graph::qos_pipe::ingress` | 825 | 9 |
| `drasi_lib::graph::qos_pipe::recovery` | 92 | 1 |
| `drasi_lib::graph::qos_pipe::replay` | 225 | 4 |
| `drasi_lib::graph::qos_pipe::retirement` | 60 | 1 |
| `drasi_lib::graph::qos_pipe::shared` | 677 | 7 |
| `drasi_lib::graph::qos_pipe::state` | 71 | 0 |
| `drasi_lib::graph::query` | 592 | 2 |
| `drasi_lib::graph::query_api` | 707 | 3 |
| `drasi_lib::graph::query_bootstrap` | 111 | 3 |
| `drasi_lib::graph::query_catalog` | 714 | 16 |
| `drasi_lib::graph::query_codec` | 1 | 0 |
| `drasi_lib::graph::query_configuration` | 111 | 2 |
| `drasi_lib::graph::query_construction` | 183 | 4 |
| `drasi_lib::graph::query_identity` | 1 | 0 |
| `drasi_lib::graph::query_scheduling` | 399 | 6 |
| `drasi_lib::graph::ranked_pipe` | 435 | 10 |
| `drasi_lib::graph::recovery` | 240 | 10 |
| `drasi_lib::graph::retained_pipe` | 621 | 14 |
| `drasi_lib::graph::retained_store` | 917 | 9 |
| `drasi_lib::graph::runtime` | 996 | 2 |
| `drasi_lib::graph::runtime::configuration` | 354 | 0 |
| `drasi_lib::graph::runtime::events` | 213 | 2 |
| `drasi_lib::graph::runtime::graph_query` | 1235 | 4 |
| `drasi_lib::graph::runtime::inspection` | 874 | 0 |
| `drasi_lib::graph::runtime::managed` | 368 | 2 |
| `drasi_lib::graph::runtime::query_assembly` | 886 | 0 |
| `drasi_lib::graph::runtime::snapshot` | 105 | 0 |
| `drasi_lib::graph::shared_storage` | 105 | 1 |
| `drasi_lib::graph::source_progress` | 891 | 9 |
| `drasi_lib::graph::source_transaction` | 1 | 0 |
| `drasi_lib::graph::state_transfer` | 207 | 6 |
| `drasi_lib::graph::state_transfer::file` | 216 | 3 |
| `drasi_lib::graph::state_transfer::lane` | 414 | 10 |
| `drasi_lib::graph::time_merge` | 944 | 13 |
| `drasi_lib::graph::time_merge::factory` | 263 | 2 |
| `drasi_lib::graph::time_merge::recovery` | 391 | 1 |
| `drasi_lib::graph::time_merge::storage` | 147 | 4 |
| `drasi_lib::graph::transaction_state` | 304 | 2 |
| `drasi_lib::graph::transaction_transformer` | 998 | 15 |
| `drasi_lib::indexes` | 5 | 0 |
| `drasi_lib::indexes::config` | 16 | 2 |
| `drasi_lib::indexes::providers` | 86 | 2 |
| `drasi_lib::inspection` | 350 | 1 |
| `drasi_lib::lib_core` | 585 | 3 |
| `drasi_lib::lib_core_ops` | 5 | 0 |
| `drasi_lib::lib_core_ops::graph_ops` | 68 | 0 |
| `drasi_lib::lib_core_ops::metrics_ops` | 38 | 0 |
| `drasi_lib::lib_core_ops::query_ops` | 248 | 0 |
| `drasi_lib::lib_core_ops::reaction_ops` | 127 | 0 |
| `drasi_lib::lib_core_ops::source_ops` | 135 | 0 |
| `drasi_lib::management` | 436 | 9 |
| `drasi_lib::management::authoring` | 29 | 2 |
| `drasi_lib::management::declarations` | 64 | 0 |
| `drasi_lib::management::memory` | 223 | 3 |
| `drasi_lib::management::queries` | 127 | 2 |
| `drasi_lib::management::runtime` | 1977 | 8 |
| `drasi_lib::management::runtime::prepare` | 744 | 0 |
| `drasi_lib::management::runtime::update_planning` | 647 | 0 |
| `drasi_lib::management::store` | 136 | 10 |
| `drasi_lib::management::transitions` | 517 | 3 |
| `drasi_lib::management::updates` | 94 | 3 |
| `drasi_lib::managers` | 244 | 2 |
| `drasi_lib::metrics` | 4 | 0 |
| `drasi_lib::metrics::query_metrics` | 124 | 4 |
| `drasi_lib::observability` | 36 | 0 |
| `drasi_lib::observability::bootstrap` | 113 | 4 |
| `drasi_lib::observability::component_log` | 262 | 7 |
| `drasi_lib::observability::detail_metrics` | 245 | 9 |
| `drasi_lib::observability::event_history` | 132 | 2 |
| `drasi_lib::observability::handled_branch` | 222 | 1 |
| `drasi_lib::observability::log_runtime` | 482 | 8 |
| `drasi_lib::observability::operations` | 1183 | 8 |
| `drasi_lib::observability::plugin_spans` | 365 | 10 |
| `drasi_lib::observability::plugin_telemetry` | 293 | 1 |
| `drasi_lib::observability::query_transaction` | 408 | 9 |
| `drasi_lib::observability::queues` | 169 | 3 |
| `drasi_lib::observability::telemetry` | 452 | 4 |
| `drasi_lib::observability::tracing_layer` | 246 | 6 |
| `drasi_lib::observability::worker` | 219 | 5 |
| `drasi_lib::queries` | 6 | 0 |
| `drasi_lib::queries::label_extractor` | 99 | 3 |
| `drasi_lib::queries::manager` | 198 | 1 |
| `drasi_lib::queries::traits` | 32 | 1 |
| `drasi_lib::query_results` | 207 | 11 |
| `drasi_lib::schema` | 4 | 0 |
| `drasi_lib::state_guard` | 33 | 1 |
| `drasi_lib::test_support` | 293 | 7 |
| `drasi_lib::test_support::lifecycle_contexts` | 32 | 0 |
| `drasi_lib::workers` | 9 | 0 |
| `drasi_query_common` | 45 | 0 |
| `drasi_query_common::configuration` | 160 | 2 |
| `drasi_query_common::definition` | 105 | 1 |
| `drasi_query_common::execution` | 190 | 2 |
| `drasi_query_common::publication` | 59 | 2 |
| `drasi_query_common::query_output` | 193 | 2 |
| `drasi_query_common::query_state` | 454 | 5 |
| `drasi_query_common::recovery` | 165 | 0 |
| `drasi_query_common::scheduling` | 1 | 0 |

## Extraction limitations requiring review

**22 explicit diagnostics.** These are also searchable in the companion and retained in the JSON. An unresolved or erased target is never silently matched by its short name. The field declaration remains available even when no concrete matrix edge can be inferred.

- `drasi_contracts::internal::change::ProcessingContextNode field contribution: generic/associated target T is not a concrete runtime type`
- `drasi_contracts::telemetry::execution_scope::ScopedExecution field future: generic/associated target F is not a concrete runtime type`
- `drasi_contracts::telemetry::otel::TelemetrySampler field 0: generic/associated target S is not a concrete runtime type`
- `drasi_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor field sampler: generic/associated target S is not a concrete runtime type`
- `drasi_contracts::telemetry::otel_completed::Shared field processor: generic/associated target P is not a concrete runtime type`
- `drasi_contracts::workers::Observed field future: generic/associated target F is not a concrete runtime type`
- `drasi_contracts::workers::WorkerCompletion field 0: generic/associated target T is not a concrete runtime type`
- `drasi_core::graph::indexes::BundleResource field resource: generic/associated target T is not a concrete runtime type`
- `drasi_core::graph::scoped_index::ScopedIndex field inner: generic/associated target T is not a concrete runtime type`
- `drasi_core::hashing::spooky::SpookyHasher field m_data: symbolic array extent SC_BUF_SIZE`
- `drasi_core::hashing::spooky::SpookyHasher field m_state: symbolic array extent SC_NUM_VARS`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target K is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target V is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field order: generic/associated target K is not a concrete runtime type`
- `drasi_core_types::models::timestamp_range::TimestampBound field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::bounded_pipe::Receiver field receiver: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::bounded_pipe::Sender field budget: generic/associated target T :: Budget is not a concrete runtime type`
- `drasi_lib::graph::bounded_pipe::Sender field sender: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::engine::specification::SharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::engine::specification::WeakSharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::ordered_heap::PriorityQueueEvent field event: generic/associated target T is not a concrete runtime type`
- `drasi_lib::query_results::ChangeMessage field payload: generic/associated target T is not a concrete runtime type`
