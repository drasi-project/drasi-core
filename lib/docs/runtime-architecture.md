# ComputationGraph runtime architecture review

This is a reviewable description of **what the source currently implements**, not a
proposal or a live heap dump. The diagrams include the main-graph query-hosting
consolidation. The generated inventory, matrix, and
namespace counts below are tied to a source fingerprint and can be refreshed.
Regenerating the data does **not** automatically verify or update these diagrams.

The native-interface separation places shared values in `core-types` and native
messages/codecs in `components/computation-contracts`. The inventory includes
those definition sites and resolves runtime re-exports to them; it does not
count aliases as additional implementations. Shared query construction and
result/read behavior lives in `components/query-common`; the linked and native
adapters use that same implementation. Graph and storage transaction ownership
remain in the host/runtime packages shown below.

**Primary invariant: one application/root ComputationGraph per DrasiLib instance.**
Declared queries use an explicitly registered native query factory, and explicitly
assembled graphs can use the same plugin. Linked reference constructors remain
explicit choices, not a fallback. Query input/timer/output helpers are members of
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
  root -->|"0..* query components"| query["NativeComponentProxy + selected query plugin<br/>one evaluator per query"]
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
[native query component](../../components/computation-plugins/transformers/query/src/indexed.rs),
[Host query construction](../../components/host-sdk/src/computation/query.rs),
[explicit linked reference](../src/computation/v1/query.rs),
[native query API adapter](../src/computation/runtime/native_query.rs),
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
  ranked --> query["NativeComponentProxy + selected query plugin"]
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
The inventory also includes shared values in `core-types`, native contracts in
`components/computation-contracts`, and shared query ownership in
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

Generated from **419 source files**; **1609 named types**. Source fingerprint: `fnv1a64:fa9d25cfbc830b70`.

Names below are definition-site paths, not duplicate public re-export paths. Block-local declarations use an explicit `<local@line>` lexical identifier because Rust provides no importable path for them. Traits and aliases are included, but are not extra runtime objects.

- `drasi_computation_contracts::admission_messages::AdmissionReceipt` — struct; [source](../../components/computation-contracts/src/admission_messages.rs#L75).
- `drasi_computation_contracts::admission_messages::AdmissionRejection` — enum; [source](../../components/computation-contracts/src/admission_messages.rs#L38).
- `drasi_computation_contracts::admission_messages::PipeError` — enum; [source](../../components/computation-contracts/src/admission_messages.rs#L7).
- `drasi_computation_contracts::admission_messages::ProducerSession` — struct; [source](../../components/computation-contracts/src/admission_messages.rs#L67).
- `drasi_computation_contracts::admission_messages::ProducerStatus` — struct; [source](../../components/computation-contracts/src/admission_messages.rs#L85).
- `drasi_computation_contracts::binary_codec::Annotation` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L626).
- `drasi_computation_contracts::binary_codec::BinaryEnvelopeCodec` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L39).
- `drasi_computation_contracts::binary_codec::BinaryEnvelopeCodecError` — enum; [source](../../components/computation-contracts/src/binary_codec.rs#L19).
- `drasi_computation_contracts::binary_codec::Buffer` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L341).
- `drasi_computation_contracts::binary_codec::ByteCounter` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L169).
- `drasi_computation_contracts::binary_codec::Control` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L431).
- `drasi_computation_contracts::binary_codec::Descriptor` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L394).
- `drasi_computation_contracts::binary_codec::Frame` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L669).
- `drasi_computation_contracts::binary_codec::Identity` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L358).
- `drasi_computation_contracts::binary_codec::Image` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L481).
- `drasi_computation_contracts::binary_codec::LimitedBuffer` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L189).
- `drasi_computation_contracts::binary_codec::Metadata` — struct; [source](../../components/computation-contracts/src/binary_codec.rs#L417).
- `drasi_computation_contracts::binary_codec::Operation` — enum; [source](../../components/computation-contracts/src/binary_codec.rs#L526).
- `drasi_computation_contracts::binary_codec::Result` — type alias; [source](../../components/computation-contracts/src/binary_codec.rs#L37).
- `drasi_computation_contracts::binary_codec::Value` — enum; [source](../../components/computation-contracts/src/binary_codec.rs#L617).
- `drasi_computation_contracts::bootstrap::BootstrapCompletion` — struct; [source](../../components/computation-contracts/src/bootstrap.rs#L22).
- `drasi_computation_contracts::bootstrap::BootstrapPreparation` — enum; [source](../../components/computation-contracts/src/bootstrap.rs#L97).
- `drasi_computation_contracts::bootstrap::BootstrapState` — trait; [source](../../components/computation-contracts/src/bootstrap.rs#L28).
- `drasi_computation_contracts::bootstrap::BootstrapStatus` — struct; [source](../../components/computation-contracts/src/bootstrap.rs#L14).
- `drasi_computation_contracts::bootstrap::BootstrapWatermark` — struct; [source](../../components/computation-contracts/src/bootstrap.rs#L39).
- `drasi_computation_contracts::bootstrap::ComputationBootstrapSnapshot` — struct; [source](../../components/computation-contracts/src/bootstrap.rs#L92).
- `drasi_computation_contracts::bootstrap_session::BootstrapLabels` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L161).
- `drasi_computation_contracts::bootstrap_session::BootstrapMarker` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L323).
- `drasi_computation_contracts::bootstrap_session::BootstrapReplayError` — enum; [source](../../components/computation-contracts/src/bootstrap_session.rs#L262).
- `drasi_computation_contracts::bootstrap_session::BootstrapRequest` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L84).
- `drasi_computation_contracts::bootstrap_session::BootstrapSessionEvent` — enum; [source](../../components/computation-contracts/src/bootstrap_session.rs#L235).
- `drasi_computation_contracts::bootstrap_session::BootstrapSessionId` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L53).
- `drasi_computation_contracts::bootstrap_session::Completion` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L330).
- `drasi_computation_contracts::bootstrap_session::Failure` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L345).
- `drasi_computation_contracts::bootstrap_session::SessionState` — struct; [source](../../components/computation-contracts/src/bootstrap_session.rs#L338).
- `drasi_computation_contracts::codec::Annotation` — struct; [source](../../components/computation-contracts/src/codec.rs#L477).
- `drasi_computation_contracts::codec::Control` — struct; [source](../../components/computation-contracts/src/codec.rs#L295).
- `drasi_computation_contracts::codec::Descriptor` — struct; [source](../../components/computation-contracts/src/codec.rs#L253).
- `drasi_computation_contracts::codec::EnvelopeCodec` — struct; [source](../../components/computation-contracts/src/codec.rs#L45).
- `drasi_computation_contracts::codec::EnvelopeCodecError` — enum; [source](../../components/computation-contracts/src/codec.rs#L31).
- `drasi_computation_contracts::codec::Frame` — struct; [source](../../components/computation-contracts/src/codec.rs#L517).
- `drasi_computation_contracts::codec::Identity` — struct; [source](../../components/computation-contracts/src/codec.rs#L225).
- `drasi_computation_contracts::codec::Image` — struct; [source](../../components/computation-contracts/src/codec.rs#L345).
- `drasi_computation_contracts::codec::ImageKind` — enum; [source](../../components/computation-contracts/src/codec.rs#L338).
- `drasi_computation_contracts::codec::LimitedBuffer` — struct; [source](../../components/computation-contracts/src/codec.rs#L203).
- `drasi_computation_contracts::codec::Metadata` — struct; [source](../../components/computation-contracts/src/codec.rs#L284).
- `drasi_computation_contracts::codec::Operation` — enum; [source](../../components/computation-contracts/src/codec.rs#L382).
- `drasi_computation_contracts::codec::Value` — enum; [source](../../components/computation-contracts/src/codec.rs#L468).
- `drasi_computation_contracts::component_data::EnvelopeMessage` — struct; [source](../../components/computation-contracts/src/component_data.rs#L155).
- `drasi_computation_contracts::component_data::InputEnvelope` — struct; [source](../../components/computation-contracts/src/component_data.rs#L103).
- `drasi_computation_contracts::component_data::OutputEnvelope` — struct; [source](../../components/computation-contracts/src/component_data.rs#L111).
- `drasi_computation_contracts::component_data::SinkBatching` — struct; [source](../../components/computation-contracts/src/component_data.rs#L34).
- `drasi_computation_contracts::component_data::SinkCompletion` — enum; [source](../../components/computation-contracts/src/component_data.rs#L22).
- `drasi_computation_contracts::component_data::WakeupSource` — trait; [source](../../components/computation-contracts/src/component_data.rs#L16).
- `drasi_computation_contracts::component_reference::ComponentReference` — enum; [source](../../components/computation-contracts/src/component_reference.rs#L10).
- `drasi_computation_contracts::component_state::ComponentStateError` — enum; [source](../../components/computation-contracts/src/component_state.rs#L59).
- `drasi_computation_contracts::component_state::StateMutation` — enum; [source](../../components/computation-contracts/src/component_state.rs#L21).
- `drasi_computation_contracts::component_state::StateValue` — struct; [source](../../components/computation-contracts/src/component_state.rs#L54).
- `drasi_computation_contracts::component_update::ComponentUpdateData` — enum; [source](../../components/computation-contracts/src/component_update.rs#L21).
- `drasi_computation_contracts::component_update::ComponentUpdateMode` — enum; [source](../../components/computation-contracts/src/component_update.rs#L9).
- `drasi_computation_contracts::component_update::ComponentUpdatePlan` — struct; [source](../../components/computation-contracts/src/component_update.rs#L34).
- `drasi_computation_contracts::configuration_constraint::ConfigurationConstraint` — struct; [source](../../components/computation-contracts/src/configuration_constraint.rs#L12).
- `drasi_computation_contracts::configuration_constraint::ConfigurationPosition` — struct; [source](../../components/computation-contracts/src/configuration_constraint.rs#L198).
- `drasi_computation_contracts::consumer_progress::ConsumerProgressProvider` — trait; [source](../../components/computation-contracts/src/consumer_progress.rs#L55).
- `drasi_computation_contracts::consumer_progress::ConsumerProgressSnapshot` — struct; [source](../../components/computation-contracts/src/consumer_progress.rs#L10).
- `drasi_computation_contracts::consumer_progress::ConsumerProgressUpdates` — trait; [source](../../components/computation-contracts/src/consumer_progress.rs#L47).
- `drasi_computation_contracts::consumer_progress::ConsumerProgressView` — struct; [source](../../components/computation-contracts/src/consumer_progress.rs#L65).
- `drasi_computation_contracts::data::ChangeOperation` — enum; [source](../../components/computation-contracts/src/data.rs#L435).
- `drasi_computation_contracts::data::ChangeSet` — struct; [source](../../components/computation-contracts/src/data.rs#L476).
- `drasi_computation_contracts::data::ChangeSetId` — struct; [source](../../components/computation-contracts/src/data.rs#L124).
- `drasi_computation_contracts::data::ChangeSetRef` — type alias; [source](../../components/computation-contracts/src/data.rs#L473).
- `drasi_computation_contracts::data::EnvelopeId` — struct; [source](../../components/computation-contracts/src/data.rs#L128).
- `drasi_computation_contracts::data::PortId` — struct; [source](../../components/computation-contracts/src/data.rs#L83).
- `drasi_computation_contracts::data::Record` — struct; [source](../../components/computation-contracts/src/data.rs#L370).
- `drasi_computation_contracts::data::RecordId` — struct; [source](../../components/computation-contracts/src/data.rs#L120).
- `drasi_computation_contracts::data::RecordImage` — enum; [source](../../components/computation-contracts/src/data.rs#L261).
- `drasi_computation_contracts::data::RecordReference` — struct; [source](../../components/computation-contracts/src/data.rs#L319).
- `drasi_computation_contracts::data::RecordValidationError` — struct; [source](../../components/computation-contracts/src/data.rs#L272).
- `drasi_computation_contracts::data::RecordValidator` — trait; [source](../../components/computation-contracts/src/data.rs#L297).
- `drasi_computation_contracts::data::ResourceId` — struct; [source](../../components/computation-contracts/src/data.rs#L84).
- `drasi_computation_contracts::data::Schema` — struct; [source](../../components/computation-contracts/src/data.rs#L350).
- `drasi_computation_contracts::data::SchemaDescriptor` — struct; [source](../../components/computation-contracts/src/data.rs#L161).
- `drasi_computation_contracts::data::SchemaFingerprint` — struct; [source](../../components/computation-contracts/src/data.rs#L150).
- `drasi_computation_contracts::data::SchemaId` — struct; [source](../../components/computation-contracts/src/data.rs#L79).
- `drasi_computation_contracts::data::SchemaSpecification` — struct; [source](../../components/computation-contracts/src/data.rs#L221).
- `drasi_computation_contracts::data::SchemaVersion` — struct; [source](../../components/computation-contracts/src/data.rs#L133).
- `drasi_computation_contracts::data::UpdateSemantics` — enum; [source](../../components/computation-contracts/src/data.rs#L428).
- `drasi_computation_contracts::delivery::CursorEpoch` — enum; [source](../../components/computation-contracts/src/delivery.rs#L54).
- `drasi_computation_contracts::delivery::DeliveryBatch` — struct; [source](../../components/computation-contracts/src/delivery.rs#L425).
- `drasi_computation_contracts::delivery::DeliveryBatchIdentity` — struct; [source](../../components/computation-contracts/src/delivery.rs#L151).
- `drasi_computation_contracts::delivery::DeliveryGuarantee` — enum; [source](../../components/computation-contracts/src/delivery.rs#L14).
- `drasi_computation_contracts::delivery::DeliveryHandler` — trait; [source](../../components/computation-contracts/src/delivery.rs#L381).
- `drasi_computation_contracts::delivery::DeliveryId` — struct; [source](../../components/computation-contracts/src/delivery.rs#L121).
- `drasi_computation_contracts::delivery::DeliveryItem` — struct; [source](../../components/computation-contracts/src/delivery.rs#L140).
- `drasi_computation_contracts::delivery::DeliveryPosition` — struct; [source](../../components/computation-contracts/src/delivery.rs#L316).
- `drasi_computation_contracts::delivery::DeliveryScope` — struct; [source](../../components/computation-contracts/src/delivery.rs#L77).
- `drasi_computation_contracts::delivery_failure::DeliveryFailure` — struct; [source](../../components/computation-contracts/src/delivery_failure.rs#L62).
- `drasi_computation_contracts::delivery_failure::DeliveryFailureClass` — enum; [source](../../components/computation-contracts/src/delivery_failure.rs#L29).
- `drasi_computation_contracts::delivery_failure::PermanentFailurePolicy` — enum; [source](../../components/computation-contracts/src/delivery_failure.rs#L139).
- `drasi_computation_contracts::description::BootstrapAcceptance` — enum; [source](../../components/computation-contracts/src/description.rs#L256).
- `drasi_computation_contracts::description::BootstrapCompletionKind` — enum; [source](../../components/computation-contracts/src/description.rs#L170).
- `drasi_computation_contracts::description::BootstrapCoordination` — struct; [source](../../components/computation-contracts/src/description.rs#L316).
- `drasi_computation_contracts::description::BootstrapInputDescription` — struct; [source](../../components/computation-contracts/src/description.rs#L281).
- `drasi_computation_contracts::description::BootstrapOutputDescription` — struct; [source](../../components/computation-contracts/src/description.rs#L216).
- `drasi_computation_contracts::description::BootstrapProtocol` — struct; [source](../../components/computation-contracts/src/description.rs#L144).
- `drasi_computation_contracts::description::ComponentCapabilities` — struct; [source](../../components/computation-contracts/src/description.rs#L34).
- `drasi_computation_contracts::description::ComponentDescription` — struct; [source](../../components/computation-contracts/src/description.rs#L373).
- `drasi_computation_contracts::description::DependencyCapabilities` — type alias; [source](../../components/computation-contracts/src/description.rs#L369).
- `drasi_computation_contracts::description::DependencyRequirement` — struct; [source](../../components/computation-contracts/src/description.rs#L362).
- `drasi_computation_contracts::description::DurabilityRequirement` — enum; [source](../../components/computation-contracts/src/description.rs#L354).
- `drasi_computation_contracts::description::ElementIdentity` — struct; [source](../../components/computation-contracts/src/description.rs#L205).
- `drasi_computation_contracts::description::ElementNamespace` — enum; [source](../../components/computation-contracts/src/description.rs#L191).
- `drasi_computation_contracts::description::Incompatibility` — enum; [source](../../components/computation-contracts/src/description.rs#L692).
- `drasi_computation_contracts::description::InputDelivery` — enum; [source](../../components/computation-contracts/src/description.rs#L94).
- `drasi_computation_contracts::description::InputDescription` — struct; [source](../../components/computation-contracts/src/description.rs#L125).
- `drasi_computation_contracts::description::OutputDescription` — struct; [source](../../components/computation-contracts/src/description.rs#L85).
- `drasi_computation_contracts::description::OutputIdentity` — enum; [source](../../components/computation-contracts/src/description.rs#L45).
- `drasi_computation_contracts::description::OutputRelation` — struct; [source](../../components/computation-contracts/src/description.rs#L73).
- `drasi_computation_contracts::description::PortDescription` — enum; [source](../../components/computation-contracts/src/description.rs#L132).
- `drasi_computation_contracts::description::ProgressPersistence` — enum; [source](../../components/computation-contracts/src/description.rs#L20).
- `drasi_computation_contracts::description::ReplayAbility` — enum; [source](../../components/computation-contracts/src/description.rs#L62).
- `drasi_computation_contracts::description::ResourceCapabilities` — struct; [source](../../components/computation-contracts/src/description.rs#L335).
- `drasi_computation_contracts::description::ResourceDurability` — enum; [source](../../components/computation-contracts/src/description.rs#L326).
- `drasi_computation_contracts::description::ServedNamespace` — enum; [source](../../components/computation-contracts/src/description.rs#L792).
- `drasi_computation_contracts::element_image::ElementImage` — enum; [source](../../components/computation-contracts/src/element_image.rs#L61).
- `drasi_computation_contracts::element_image::ElementImageError` — enum; [source](../../components/computation-contracts/src/element_image.rs#L27).
- `drasi_computation_contracts::element_patch::ElementPatch` — struct; [source](../../components/computation-contracts/src/element_patch.rs#L94).
- `drasi_computation_contracts::element_patch::ElementPatchError` — enum; [source](../../components/computation-contracts/src/element_patch.rs#L57).
- `drasi_computation_contracts::element_patch::ElementPatchKind` — enum; [source](../../components/computation-contracts/src/element_patch.rs#L23).
- `drasi_computation_contracts::envelope::ChangeEnvelope` — struct; [source](../../components/computation-contracts/src/envelope.rs#L333).
- `drasi_computation_contracts::envelope::ChangeEvent` — struct; [source](../../components/computation-contracts/src/envelope.rs#L294).
- `drasi_computation_contracts::envelope::ContextContribution` — struct; [source](../../components/computation-contracts/src/envelope.rs#L45).
- `drasi_computation_contracts::envelope::ContextEntry` — struct; [source](../../components/computation-contracts/src/envelope.rs#L39).
- `drasi_computation_contracts::envelope::ContextValue` — enum; [source](../../components/computation-contracts/src/envelope.rs#L28).
- `drasi_computation_contracts::envelope::ControlMessage` — struct; [source](../../components/computation-contracts/src/envelope.rs#L109).
- `drasi_computation_contracts::envelope::Envelope` — type alias; [source](../../components/computation-contracts/src/envelope.rs#L344).
- `drasi_computation_contracts::envelope::Lineage` — struct; [source](../../components/computation-contracts/src/envelope.rs#L220).
- `drasi_computation_contracts::envelope::ProcessingContext` — struct; [source](../../components/computation-contracts/src/envelope.rs#L87).
- `drasi_computation_contracts::envelope::SystemMetadata` — struct; [source](../../components/computation-contracts/src/envelope.rs#L134).
- `drasi_computation_contracts::error::ContractError` — enum; [source](../../components/computation-contracts/src/error.rs#L20).
- `drasi_computation_contracts::error::OperationFailures` — struct; [source](../../components/computation-contracts/src/error.rs#L130).
- `drasi_computation_contracts::error::Result` — type alias; [source](../../components/computation-contracts/src/error.rs#L127).
- `drasi_computation_contracts::exchange::ControlOperation` — enum; [source](../../components/computation-contracts/src/exchange.rs#L29).
- `drasi_computation_contracts::exchange::QueryResult` — struct; [source](../../components/computation-contracts/src/exchange.rs#L235).
- `drasi_computation_contracts::exchange::ResultDiff` — enum; [source](../../components/computation-contracts/src/exchange.rs#L193).
- `drasi_computation_contracts::exchange::SourceControl` — enum; [source](../../components/computation-contracts/src/exchange.rs#L13).
- `drasi_computation_contracts::exchange::SourceEvent` — enum; [source](../../components/computation-contracts/src/exchange.rs#L37).
- `drasi_computation_contracts::exchange::SourceEventParts` — struct; [source](../../components/computation-contracts/src/exchange.rs#L133).
- `drasi_computation_contracts::exchange::SourceEventWrapper` — struct; [source](../../components/computation-contracts/src/exchange.rs#L46).
- `drasi_computation_contracts::graph_codec::ElementBeforeImage` — enum; [source](../../components/computation-contracts/src/graph_codec.rs#L83).
- `drasi_computation_contracts::graph_codec::GraphChangeCodec` — struct; [source](../../components/computation-contracts/src/graph_codec.rs#L131).
- `drasi_computation_contracts::graph_codec::GraphCodecError` — enum; [source](../../components/computation-contracts/src/graph_codec.rs#L55).
- `drasi_computation_contracts::graph_codec::GraphControl` — enum; [source](../../components/computation-contracts/src/graph_codec.rs#L113).
- `drasi_computation_contracts::graph_codec::GraphValidator` — struct; [source](../../components/computation-contracts/src/graph_codec.rs#L707).
- `drasi_computation_contracts::graph_codec::LegacySourceMetadata` — struct; [source](../../components/computation-contracts/src/graph_codec.rs#L119).
- `drasi_computation_contracts::graph_codec::OrderedFuture` — struct; [source](../../components/computation-contracts/src/graph_codec.rs#L106).
- `drasi_computation_contracts::graph_codec::result_change::ResultChange` — enum; [source](../../components/computation-contracts/src/graph_codec/result_change.rs#L8).
- `drasi_computation_contracts::graph_codec::result_node::ResultNodeError` — enum; [source](../../components/computation-contracts/src/graph_codec/result_node.rs#L19).
- `drasi_computation_contracts::graph_codec::result_node::ResultNodeProjector` — struct; [source](../../components/computation-contracts/src/graph_codec/result_node.rs#L78).
- `drasi_computation_contracts::graph_codec::result_node::ResultOperationMetadata` — struct; [source](../../components/computation-contracts/src/graph_codec/result_node.rs#L41).
- `drasi_computation_contracts::graph_codec::result_node::ResultProjection` — struct; [source](../../components/computation-contracts/src/graph_codec/result_node.rs#L52).
- `drasi_computation_contracts::graph_view::BoundOutput` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L574).
- `drasi_computation_contracts::graph_view::ChangeNotification` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L267).
- `drasi_computation_contracts::graph_view::ChangeRoute` — enum; [source](../../components/computation-contracts/src/graph_view.rs#L101).
- `drasi_computation_contracts::graph_view::GraphChange` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L111).
- `drasi_computation_contracts::graph_view::GraphChangeBatch` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L581).
- `drasi_computation_contracts::graph_view::GraphChangeKind` — enum; [source](../../components/computation-contracts/src/graph_view.rs#L78).
- `drasi_computation_contracts::graph_view::GraphElementKind` — enum; [source](../../components/computation-contracts/src/graph_view.rs#L91).
- `drasi_computation_contracts::graph_view::GraphViewError` — enum; [source](../../components/computation-contracts/src/graph_view.rs#L53).
- `drasi_computation_contracts::graph_view::OutputAlias` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L355).
- `drasi_computation_contracts::graph_view::OutputAliases` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L366).
- `drasi_computation_contracts::graph_view::SinkOutput` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L334).
- `drasi_computation_contracts::graph_view::SinkOutputs` — struct; [source](../../components/computation-contracts/src/graph_view.rs#L397).
- `drasi_computation_contracts::identity::ComponentRole` — enum; [source](../../components/computation-contracts/src/identity.rs#L42).
- `drasi_computation_contracts::identity::ComponentSemanticKind` — enum; [source](../../components/computation-contracts/src/identity.rs#L71).
- `drasi_computation_contracts::identity::ImplementationIdentity` — struct; [source](../../components/computation-contracts/src/identity.rs#L13).
- `drasi_computation_contracts::identity::PluginIdentity` — struct; [source](../../components/computation-contracts/src/identity.rs#L7).
- `drasi_computation_contracts::input_position::InputPositionComparator` — trait; [source](../../components/computation-contracts/src/input_position.rs#L7).
- `drasi_computation_contracts::input_position::InputPositionPolicy` — struct; [source](../../components/computation-contracts/src/input_position.rs#L17).
- `drasi_computation_contracts::internal::change::ProcessingContext` — struct; [source](../../components/computation-contracts/src/internal/change/mod.rs#L28).
- `drasi_computation_contracts::internal::change::ProcessingContextNode` — struct; [source](../../components/computation-contracts/src/internal/change/mod.rs#L22).
- `drasi_computation_contracts::internal::change::StableIdBuilder` — struct; [source](../../components/computation-contracts/src/internal/change/mod.rs#L75).
- `drasi_computation_contracts::internal::typed_change::AddedRecord` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L236).
- `drasi_computation_contracts::internal::typed_change::ChangeContractError` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L353).
- `drasi_computation_contracts::internal::typed_change::ChangeEnvelope` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L860).
- `drasi_computation_contracts::internal::typed_change::ChangeSchema` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L101).
- `drasi_computation_contracts::internal::typed_change::ChangeSchemaKind` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L72).
- `drasi_computation_contracts::internal::typed_change::ChangeSet` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L370).
- `drasi_computation_contracts::internal::typed_change::ChangeSetId` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L179).
- `drasi_computation_contracts::internal::typed_change::ChangeSetRef` — type alias; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L50).
- `drasi_computation_contracts::internal::typed_change::DeletedRecord` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L320).
- `drasi_computation_contracts::internal::typed_change::GraphRecord` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L191).
- `drasi_computation_contracts::internal::typed_change::RecordData` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L208).
- `drasi_computation_contracts::internal::typed_change::RecordIdentity` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L185).
- `drasi_computation_contracts::internal::typed_change::SchemaFingerprint` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L92).
- `drasi_computation_contracts::internal::typed_change::SchemaRef` — type alias; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L51).
- `drasi_computation_contracts::internal::typed_change::SchemaVersion` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L78).
- `drasi_computation_contracts::internal::typed_change::StableIdBuilder` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L937).
- `drasi_computation_contracts::internal::typed_change::SystemMetadata` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L625).
- `drasi_computation_contracts::internal::typed_change::SystemMetadataExtensions` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L590).
- `drasi_computation_contracts::internal::typed_change::TraceMetadata` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L564).
- `drasi_computation_contracts::internal::typed_change::UpdateMetadata` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L220).
- `drasi_computation_contracts::internal::typed_change::UpdateSemantics` — enum; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L214).
- `drasi_computation_contracts::internal::typed_change::UpdatedRecord` — struct; [source](../../components/computation-contracts/src/internal/typed_change/mod.rs#L265).
- `drasi_computation_contracts::internal::typed_change::adapters::ChangeAdapterError` — enum; [source](../../components/computation-contracts/src/internal/typed_change/adapters.rs#L42).
- `drasi_computation_contracts::internal::typed_change::adapters::QueryEnvelopeMetadata` — struct; [source](../../components/computation-contracts/src/internal/typed_change/adapters.rs#L69).
- `drasi_computation_contracts::internal::typed_change::canonical::CanonicalEncoder` — struct; [source](../../components/computation-contracts/src/internal/typed_change/canonical.rs#L68).
- `drasi_computation_contracts::internal::typed_change::canonical::CanonicalEncodingError` — enum; [source](../../components/computation-contracts/src/internal/typed_change/canonical.rs#L40).
- `drasi_computation_contracts::internal::typed_change::canonical::FloatBitsCapture` — struct; [source](../../components/computation-contracts/src/internal/typed_change/canonical.rs#L659).
- `drasi_computation_contracts::lifecycle::ApplyError` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L346).
- `drasi_computation_contracts::lifecycle::Assessment` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L290).
- `drasi_computation_contracts::lifecycle::DisposeReason` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L27).
- `drasi_computation_contracts::lifecycle::LifecycleCapabilities` — struct; [source](../../components/computation-contracts/src/lifecycle.rs#L375).
- `drasi_computation_contracts::lifecycle::LifecycleError` — struct; [source](../../components/computation-contracts/src/lifecycle.rs#L80).
- `drasi_computation_contracts::lifecycle::LifecycleErrorKind` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L66).
- `drasi_computation_contracts::lifecycle::LifecycleResult` — type alias; [source](../../components/computation-contracts/src/lifecycle.rs#L89).
- `drasi_computation_contracts::lifecycle::OperationScope` — struct; [source](../../components/computation-contracts/src/lifecycle.rs#L195).
- `drasi_computation_contracts::lifecycle::StateIntent` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L41).
- `drasi_computation_contracts::lifecycle::StopMode` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L15).
- `drasi_computation_contracts::lifecycle::UpdateBoundary` — enum; [source](../../components/computation-contracts/src/lifecycle.rs#L258).
- `drasi_computation_contracts::output_follow::OutputFollow` — trait; [source](../../components/computation-contracts/src/output_follow.rs#L43).
- `drasi_computation_contracts::output_follow::OutputFollowHub` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L180).
- `drasi_computation_contracts::output_follow::OutputFollowLimits` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L25).
- `drasi_computation_contracts::output_follow::OutputSnapshotFollow` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L51).
- `drasi_computation_contracts::output_follow::ReadResult` — type alias; [source](../../components/computation-contracts/src/output_follow.rs#L23).
- `drasi_computation_contracts::output_follow::SnapshotFollowProvider` — trait; [source](../../components/computation-contracts/src/output_follow.rs#L70).
- `drasi_computation_contracts::output_follow::Tail` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L132).
- `drasi_computation_contracts::output_follow::TailFailure` — enum; [source](../../components/computation-contracts/src/output_follow.rs#L81).
- `drasi_computation_contracts::output_follow::TailReader` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L147).
- `drasi_computation_contracts::output_follow::TailState` — struct; [source](../../components/computation-contracts/src/output_follow.rs#L115).
- `drasi_computation_contracts::output_identity::Candidate` — struct; [source](../../components/computation-contracts/src/output_identity.rs#L125).
- `drasi_computation_contracts::output_identity::Producer` — enum; [source](../../components/computation-contracts/src/output_identity.rs#L54).
- `drasi_computation_contracts::output_identity::ReplayRejection` — enum; [source](../../components/computation-contracts/src/output_identity.rs#L38).
- `drasi_computation_contracts::output_read::IndependentStateProvider` — trait; [source](../../components/computation-contracts/src/output_read.rs#L365).
- `drasi_computation_contracts::output_read::InputBinding` — struct; [source](../../components/computation-contracts/src/output_read.rs#L42).
- `drasi_computation_contracts::output_read::OutputCapability` — enum; [source](../../components/computation-contracts/src/output_read.rs#L63).
- `drasi_computation_contracts::output_read::OutputCursor` — struct; [source](../../components/computation-contracts/src/output_read.rs#L127).
- `drasi_computation_contracts::output_read::OutputEndpoint` — struct; [source](../../components/computation-contracts/src/output_read.rs#L27).
- `drasi_computation_contracts::output_read::OutputPortReaders` — struct; [source](../../components/computation-contracts/src/output_read.rs#L425).
- `drasi_computation_contracts::output_read::OutputReadError` — enum; [source](../../components/computation-contracts/src/output_read.rs#L80).
- `drasi_computation_contracts::output_read::OutputReaders` — struct; [source](../../components/computation-contracts/src/output_read.rs#L456).
- `drasi_computation_contracts::output_read::OutputReplay` — struct; [source](../../components/computation-contracts/src/output_read.rs#L279).
- `drasi_computation_contracts::output_read::OutputSnapshot` — struct; [source](../../components/computation-contracts/src/output_read.rs#L212).
- `drasi_computation_contracts::output_read::ReplayProvider` — trait; [source](../../components/computation-contracts/src/output_read.rs#L413).
- `drasi_computation_contracts::output_read::SnapshotProvider` — trait; [source](../../components/computation-contracts/src/output_read.rs#L351).
- `drasi_computation_contracts::output_read::StateProjector` — trait; [source](../../components/computation-contracts/src/output_read.rs#L377).
- `drasi_computation_contracts::output_read::StateScan` — type alias; [source](../../components/computation-contracts/src/output_read.rs#L358).
- `drasi_computation_contracts::output_read::WeakOutputPortReaders` — struct; [source](../../components/computation-contracts/src/output_read.rs#L606).
- `drasi_computation_contracts::output_read::WeakOutputReaders` — struct; [source](../../components/computation-contracts/src/output_read.rs#L698).
- `drasi_computation_contracts::pause::PauseControl` — struct; [source](../../components/computation-contracts/src/pause.rs#L39).
- `drasi_computation_contracts::pause::PauseGate` — struct; [source](../../components/computation-contracts/src/pause.rs#L207).
- `drasi_computation_contracts::pause::PauseState` — enum; [source](../../components/computation-contracts/src/pause.rs#L24).
- `drasi_computation_contracts::pause::Request` — struct; [source](../../components/computation-contracts/src/pause.rs#L33).
- `drasi_computation_contracts::port_formats::CataloguePort` — struct; [source](../../components/computation-contracts/src/port_formats.rs#L53).
- `drasi_computation_contracts::port_formats::PortFormatAlternative` — struct; [source](../../components/computation-contracts/src/port_formats.rs#L45).
- `drasi_computation_contracts::port_formats::PortFormatCatalogue` — struct; [source](../../components/computation-contracts/src/port_formats.rs#L66).
- `drasi_computation_contracts::port_formats::PortOverride` — struct; [source](../../components/computation-contracts/src/port_formats.rs#L60).
- `drasi_computation_contracts::ports::<local@268>::Specification` — struct; [source](../../components/computation-contracts/src/ports.rs#L268).
- `drasi_computation_contracts::ports::ComponentDescriptor` — struct; [source](../../components/computation-contracts/src/ports.rs#L251).
- `drasi_computation_contracts::ports::OutputProgress` — enum; [source](../../components/computation-contracts/src/ports.rs#L29).
- `drasi_computation_contracts::ports::PipeCapabilities` — struct; [source](../../components/computation-contracts/src/ports.rs#L87).
- `drasi_computation_contracts::ports::PipeCapability` — enum; [source](../../components/computation-contracts/src/ports.rs#L41).
- `drasi_computation_contracts::ports::PipeRequirements` — struct; [source](../../components/computation-contracts/src/ports.rs#L69).
- `drasi_computation_contracts::ports::PortDescriptor` — struct; [source](../../components/computation-contracts/src/ports.rs#L177).
- `drasi_computation_contracts::ports::PortDirection` — enum; [source](../../components/computation-contracts/src/ports.rs#L23).
- `drasi_computation_contracts::ports::PortKind` — enum; [source](../../components/computation-contracts/src/ports.rs#L158).
- `drasi_computation_contracts::primary_ports::PortPrimaries` — struct; [source](../../components/computation-contracts/src/primary_ports.rs#L25).
- `drasi_computation_contracts::producer_identity::GraphProducerIdentity` — struct; [source](../../components/computation-contracts/src/producer_identity.rs#L10).
- `drasi_computation_contracts::producer_identity::GraphProducerProgress` — struct; [source](../../components/computation-contracts/src/producer_identity.rs#L102).
- `drasi_computation_contracts::progress::SourceProgressKey` — enum; [source](../../components/computation-contracts/src/progress.rs#L10).
- `drasi_computation_contracts::progress::SourceProgressProvider` — trait; [source](../../components/computation-contracts/src/progress.rs#L56).
- `drasi_computation_contracts::progress::SourceProgressSnapshot` — struct; [source](../../components/computation-contracts/src/progress.rs#L16).
- `drasi_computation_contracts::progress::SourceProgressUpdates` — trait; [source](../../components/computation-contracts/src/progress.rs#L37).
- `drasi_computation_contracts::progress::SourceProgressView` — struct; [source](../../components/computation-contracts/src/progress.rs#L67).
- `drasi_computation_contracts::query_codec::DecodedQueryRow` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L113).
- `drasi_computation_contracts::query_codec::ProjectionContext` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L164).
- `drasi_computation_contracts::query_codec::ProjectionOperation` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L157).
- `drasi_computation_contracts::query_codec::ProjectionScope` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L149).
- `drasi_computation_contracts::query_codec::QueryChangeCodec` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L198).
- `drasi_computation_contracts::query_codec::QueryCodecError` — enum; [source](../../components/computation-contracts/src/query_codec.rs#L55).
- `drasi_computation_contracts::query_codec::QueryInputOrigin` — enum; [source](../../components/computation-contracts/src/query_codec.rs#L83).
- `drasi_computation_contracts::query_codec::QueryOutputMetadata` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L92).
- `drasi_computation_contracts::query_codec::QueryProjection` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L128).
- `drasi_computation_contracts::query_codec::QueryRowKind` — enum; [source](../../components/computation-contracts/src/query_codec.rs#L102).
- `drasi_computation_contracts::query_codec::RecoveryPayload` — struct; [source](../../components/computation-contracts/src/query_codec.rs#L192).
- `drasi_computation_contracts::query_configuration::ComputationQueryLanguage` — enum; [source](../../components/computation-contracts/src/query_configuration.rs#L13).
- `drasi_computation_contracts::query_configuration::QueryConfigurationSource` — trait; [source](../../components/computation-contracts/src/query_configuration.rs#L123).
- `drasi_computation_contracts::query_configuration::QueryExecutionSettings` — struct; [source](../../components/computation-contracts/src/query_configuration.rs#L107).
- `drasi_computation_contracts::query_configuration::QueryInputConfig` — struct; [source](../../components/computation-contracts/src/query_configuration.rs#L20).
- `drasi_computation_contracts::query_configuration::QueryResultConfig` — struct; [source](../../components/computation-contracts/src/query_configuration.rs#L86).
- `drasi_computation_contracts::query_identity::IdentityRecord` — struct; [source](../../components/computation-contracts/src/query_identity.rs#L60).
- `drasi_computation_contracts::query_identity::QueryIdentityError` — enum; [source](../../components/computation-contracts/src/query_identity.rs#L46).
- `drasi_computation_contracts::query_identity::QueryRecoveryIdentity` — struct; [source](../../components/computation-contracts/src/query_identity.rs#L24).
- `drasi_computation_contracts::query_joins::QueryJoinConfig` — struct; [source](../../components/computation-contracts/src/query_joins.rs#L9).
- `drasi_computation_contracts::query_joins::QueryJoinKeyConfig` — struct; [source](../../components/computation-contracts/src/query_joins.rs#L35).
- `drasi_computation_contracts::query_read::QueryDescription` — struct; [source](../../components/computation-contracts/src/query_read.rs#L18).
- `drasi_computation_contracts::query_read::QueryOutputObservation` — struct; [source](../../components/computation-contracts/src/query_read.rs#L57).
- `drasi_computation_contracts::query_read::QueryOutputView` — struct; [source](../../components/computation-contracts/src/query_read.rs#L44).
- `drasi_computation_contracts::query_read::QueryViewProvider` — trait; [source](../../components/computation-contracts/src/query_read.rs#L108).
- `drasi_computation_contracts::query_recovery::QueryHistoryError` — enum; [source](../../components/computation-contracts/src/query_recovery.rs#L35).
- `drasi_computation_contracts::query_recovery::QueryOptions` — struct; [source](../../components/computation-contracts/src/query_recovery.rs#L99).
- `drasi_computation_contracts::query_recovery::QueryPublicationMode` — enum; [source](../../components/computation-contracts/src/query_recovery.rs#L90).
- `drasi_computation_contracts::query_recovery::QueryRecoveryError` — enum; [source](../../components/computation-contracts/src/query_recovery.rs#L105).
- `drasi_computation_contracts::query_recovery::QueryRecoveryHead` — struct; [source](../../components/computation-contracts/src/query_recovery.rs#L8).
- `drasi_computation_contracts::query_recovery::QueryRecoveryPolicy` — enum; [source](../../components/computation-contracts/src/query_recovery.rs#L83).
- `drasi_computation_contracts::query_recovery::QueryRecoveryReader` — trait; [source](../../components/computation-contracts/src/query_recovery.rs#L69).
- `drasi_computation_contracts::query_recovery::QueryRecoveryView` — struct; [source](../../components/computation-contracts/src/query_recovery.rs#L16).
- `drasi_computation_contracts::reconnect::Backoff` — struct; [source](../../components/computation-contracts/src/reconnect.rs#L53).
- `drasi_computation_contracts::reconnect::BackoffPolicy` — struct; [source](../../components/computation-contracts/src/reconnect.rs#L19).
- `drasi_computation_contracts::scheduling::CommittedSchedule` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L147).
- `drasi_computation_contracts::scheduling::Deadline` — enum; [source](../../components/computation-contracts/src/scheduling.rs#L201).
- `drasi_computation_contracts::scheduling::FutureWakeup` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L206).
- `drasi_computation_contracts::scheduling::PhysicalClock` — trait; [source](../../components/computation-contracts/src/scheduling.rs#L125).
- `drasi_computation_contracts::scheduling::Schedule` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L142).
- `drasi_computation_contracts::scheduling::ScheduledRequest` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L24).
- `drasi_computation_contracts::scheduling::ScheduledWork` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L74).
- `drasi_computation_contracts::scheduling::ScheduledWorkToken` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L49).
- `drasi_computation_contracts::scheduling::SystemPhysicalClock` — struct; [source](../../components/computation-contracts/src/scheduling.rs#L131).
- `drasi_computation_contracts::snapshot::QueryResultSnapshot` — struct; [source](../../components/computation-contracts/src/snapshot.rs#L6).
- `drasi_computation_contracts::snapshot_consumer::SnapshotConsumer` — trait; [source](../../components/computation-contracts/src/snapshot_consumer.rs#L10).
- `drasi_computation_contracts::source_failure::SourceFailure` — enum; [source](../../components/computation-contracts/src/source_failure.rs#L12).
- `drasi_computation_contracts::source_schema::SourceSchemaReader` — trait; [source](../../components/computation-contracts/src/source_schema.rs#L9).
- `drasi_computation_contracts::source_transaction::ContextScope` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L75).
- `drasi_computation_contracts::source_transaction::Current` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L667).
- `drasi_computation_contracts::source_transaction::Group` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L238).
- `drasi_computation_contracts::source_transaction::PreparedSourceTransaction` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L510).
- `drasi_computation_contracts::source_transaction::ReplayProgress` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L48).
- `drasi_computation_contracts::source_transaction::SourceTransaction` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L539).
- `drasi_computation_contracts::source_transaction::SourceTransactionBuilder` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L385).
- `drasi_computation_contracts::source_transaction::SourceTransactionCodec` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L672).
- `drasi_computation_contracts::source_transaction::SourceTransactionError` — enum; [source](../../components/computation-contracts/src/source_transaction.rs#L147).
- `drasi_computation_contracts::source_transaction::SourceTransactionLimit` — enum; [source](../../components/computation-contracts/src/source_transaction.rs#L141).
- `drasi_computation_contracts::source_transaction::SourceTransactionLimits` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L122).
- `drasi_computation_contracts::source_transaction::SourceTransactionMetadata` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L640).
- `drasi_computation_contracts::source_transaction::StoredFrame` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L272).
- `drasi_computation_contracts::source_transaction::StoredOperation` — enum; [source](../../components/computation-contracts/src/source_transaction.rs#L284).
- `drasi_computation_contracts::source_transaction::StoredRecord` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L292).
- `drasi_computation_contracts::source_transaction::TransactionContext` — struct; [source](../../components/computation-contracts/src/source_transaction.rs#L57).
- `drasi_computation_contracts::telemetry::BatchTraceParent` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L93).
- `drasi_computation_contracts::telemetry::ResolvedTelemetry` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L334).
- `drasi_computation_contracts::telemetry::Result` — type alias; [source](../../components/computation-contracts/src/telemetry/mod.rs#L65).
- `drasi_computation_contracts::telemetry::RootSampling` — enum; [source](../../components/computation-contracts/src/telemetry/mod.rs#L186).
- `drasi_computation_contracts::telemetry::SamplingRatio` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L194).
- `drasi_computation_contracts::telemetry::TelemetryError` — enum; [source](../../components/computation-contracts/src/telemetry/mod.rs#L48).
- `drasi_computation_contracts::telemetry::TelemetryProfile` — enum; [source](../../components/computation-contracts/src/telemetry/mod.rs#L145).
- `drasi_computation_contracts::telemetry::TelemetryScope` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L425).
- `drasi_computation_contracts::telemetry::TelemetryScopeRecord` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L433).
- `drasi_computation_contracts::telemetry::TelemetrySettings` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L223).
- `drasi_computation_contracts::telemetry::TraceLinkLimits` — struct; [source](../../components/computation-contracts/src/telemetry/mod.rs#L67).
- `drasi_computation_contracts::telemetry::catalogue::MetricDefinition` — struct; [source](../../components/computation-contracts/src/telemetry/catalogue.rs#L111).
- `drasi_computation_contracts::telemetry::catalogue::MetricKind` — enum; [source](../../components/computation-contracts/src/telemetry/catalogue.rs#L14).
- `drasi_computation_contracts::telemetry::catalogue::MetricUnit` — enum; [source](../../components/computation-contracts/src/telemetry/catalogue.rs#L21).
- `drasi_computation_contracts::telemetry::catalogue::ObservationDetail` — enum; [source](../../components/computation-contracts/src/telemetry/catalogue.rs#L6).
- `drasi_computation_contracts::telemetry::catalogue::SpanDefinition` — struct; [source](../../components/computation-contracts/src/telemetry/catalogue.rs#L60).
- `drasi_computation_contracts::telemetry::execution::ExecutionContext` — struct; [source](../../components/computation-contracts/src/telemetry/execution.rs#L186).
- `drasi_computation_contracts::telemetry::execution::ExecutionContextRecord` — struct; [source](../../components/computation-contracts/src/telemetry/execution.rs#L194).
- `drasi_computation_contracts::telemetry::execution::TraceContextFields` — struct; [source](../../components/computation-contracts/src/telemetry/execution.rs#L22).
- `drasi_computation_contracts::telemetry::execution::TraceContextV1` — struct; [source](../../components/computation-contracts/src/telemetry/execution.rs#L12).
- `drasi_computation_contracts::telemetry::execution_scope::ComponentExecutionScope` — struct; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L46); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::execution_scope::EnteredScope` — struct; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L286); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::execution_scope::ExecutionScope` — struct; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L53); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::execution_scope::ScopedExecution` — struct; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L302); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::execution_scope::TraceContextAdapter` — trait; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L17); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::execution_scope::TraceContextGuard` — trait; [source](../../components/computation-contracts/src/telemetry/execution_scope.rs#L14); conditional: `cfg (feature = "tracing-context")`.
- `drasi_computation_contracts::telemetry::facade::Context` — struct; [source](../../components/computation-contracts/src/telemetry/facade.rs#L65); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::facade::MetricRegistrationContext` — struct; [source](../../components/computation-contracts/src/telemetry/facade.rs#L70); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::facade::PluginMetricDefinition` — struct; [source](../../components/computation-contracts/src/telemetry/facade.rs#L17); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::facade::RegisteredMetric` — enum; [source](../../components/computation-contracts/src/telemetry/facade.rs#L25); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::handled_branch::Branch` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L160).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchContext` — enum; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L66).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchDiagnostics` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L133).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchKey` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L150).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchLease` — trait; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L24).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchLimits` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L105).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchOutput` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L74).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchToken` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L17).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchTracker` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L190).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchTransport` — trait; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L42).
- `drasi_computation_contracts::telemetry::handled_branch::HandledBranchUnavailable` — enum; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L55).
- `drasi_computation_contracts::telemetry::handled_branch::LocalLease` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L503).
- `drasi_computation_contracts::telemetry::handled_branch::Origin` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L168).
- `drasi_computation_contracts::telemetry::handled_branch::Resolver` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L535).
- `drasi_computation_contracts::telemetry::handled_branch::State` — struct; [source](../../components/computation-contracts/src/telemetry/handled_branch.rs#L176).
- `drasi_computation_contracts::telemetry::lifetime::<local@231>::Reporting` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L231).
- `drasi_computation_contracts::telemetry::lifetime::Diagnostics` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L175).
- `drasi_computation_contracts::telemetry::lifetime::Lifetime` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L18).
- `drasi_computation_contracts::telemetry::lifetime::TelemetryDiagnostics` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L180).
- `drasi_computation_contracts::telemetry::lifetime::TelemetryLifetime` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L14).
- `drasi_computation_contracts::telemetry::lifetime::TelemetryLoss` — enum; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L135).
- `drasi_computation_contracts::telemetry::lifetime::TelemetryLossSnapshot` — struct; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L163).
- `drasi_computation_contracts::telemetry::lifetime::TelemetryRetirement` — trait; [source](../../components/computation-contracts/src/telemetry/lifetime.rs#L24).
- `drasi_computation_contracts::telemetry::otel::OpenTelemetryContextAdapter` — struct; [source](../../components/computation-contracts/src/telemetry/otel.rs#L21); conditional: `cfg (feature = "otel-context")`.
- `drasi_computation_contracts::telemetry::otel::OperationSampling` — struct; [source](../../components/computation-contracts/src/telemetry/otel.rs#L26); conditional: `cfg (feature = "otel-context")`.
- `drasi_computation_contracts::telemetry::otel::TelemetrySampler` — struct; [source](../../components/computation-contracts/src/telemetry/otel.rs#L32); conditional: `cfg (feature = "otel-context")`.
- `drasi_computation_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor` — struct; [source](../../components/computation-contracts/src/telemetry/otel_completed.rs#L29); conditional: `cfg (all (feature = "otel-context" , feature = "metrics-facade"))`.
- `drasi_computation_contracts::telemetry::otel_completed::Shared` — struct; [source](../../components/computation-contracts/src/telemetry/otel_completed.rs#L23); conditional: `cfg (all (feature = "otel-context" , feature = "metrics-facade"))`.
- `drasi_computation_contracts::telemetry::plugin::CollectedSpan` — struct; [source](../../components/computation-contracts/src/telemetry/plugin.rs#L133); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::plugin::CompletedSpanProcessor` — trait; [source](../../components/computation-contracts/src/telemetry/plugin.rs#L141); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::plugin::PluginTelemetry` — struct; [source](../../components/computation-contracts/src/telemetry/plugin.rs#L60); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::plugin::PluginTelemetryBackend` — trait; [source](../../components/computation-contracts/src/telemetry/plugin.rs#L12); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::query::QueryObservation` — trait; [source](../../components/computation-contracts/src/telemetry/query.rs#L123).
- `drasi_computation_contracts::telemetry::query::QueryObservationEvent` — enum; [source](../../components/computation-contracts/src/telemetry/query.rs#L84).
- `drasi_computation_contracts::telemetry::query::QueryObservationKind` — enum; [source](../../components/computation-contracts/src/telemetry/query.rs#L16).
- `drasi_computation_contracts::telemetry::query::QueryObservationOutcome` — enum; [source](../../components/computation-contracts/src/telemetry/query.rs#L56).
- `drasi_computation_contracts::telemetry::query::QueryObservationPhase` — enum; [source](../../components/computation-contracts/src/telemetry/query.rs#L9).
- `drasi_computation_contracts::telemetry::query::QueryObservationRequest` — struct; [source](../../components/computation-contracts/src/telemetry/query.rs#L33).
- `drasi_computation_contracts::telemetry::query::QueryObservationResult` — struct; [source](../../components/computation-contracts/src/telemetry/query.rs#L63).
- `drasi_computation_contracts::telemetry::records::<local@504>::Text` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L504).
- `drasi_computation_contracts::telemetry::records::<local@521>::Sequence` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L521).
- `drasi_computation_contracts::telemetry::records::CompletedSpan` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L131).
- `drasi_computation_contracts::telemetry::records::PluginMetricHandle` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L260).
- `drasi_computation_contracts::telemetry::records::PluginMetricRegistration` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L247).
- `drasi_computation_contracts::telemetry::records::PluginMetricUpdate` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L263).
- `drasi_computation_contracts::telemetry::records::PluginRootSampling` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L195).
- `drasi_computation_contracts::telemetry::records::PluginTelemetryConfig` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L202).
- `drasi_computation_contracts::telemetry::records::PluginTelemetryScope` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L224).
- `drasi_computation_contracts::telemetry::records::RootSpanDecision` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L188).
- `drasi_computation_contracts::telemetry::records::RootSpanRequest` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L174).
- `drasi_computation_contracts::telemetry::records::TelemetryAttribute` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L96).
- `drasi_computation_contracts::telemetry::records::TelemetryAttributes` — type alias; [source](../../components/computation-contracts/src/telemetry/records.rs#L104).
- `drasi_computation_contracts::telemetry::records::TelemetryLimits` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L22).
- `drasi_computation_contracts::telemetry::records::TelemetryLogLevel` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L151).
- `drasi_computation_contracts::telemetry::records::TelemetryLogRecord` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L160).
- `drasi_computation_contracts::telemetry::records::TelemetryRecord` — trait; [source](../../components/computation-contracts/src/telemetry/records.rs#L304).
- `drasi_computation_contracts::telemetry::records::TelemetrySpanEvent` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L121).
- `drasi_computation_contracts::telemetry::records::TelemetrySpanLink` — struct; [source](../../components/computation-contracts/src/telemetry/records.rs#L113).
- `drasi_computation_contracts::telemetry::records::TelemetrySpanStatus` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L106).
- `drasi_computation_contracts::telemetry::records::TelemetrySubmission` — enum; [source](../../components/computation-contracts/src/telemetry/records.rs#L71).
- `drasi_computation_contracts::telemetry::registration::MetricRegistration` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L59).
- `drasi_computation_contracts::telemetry::registration::MetricRegistrationGuard` — trait; [source](../../components/computation-contracts/src/telemetry/registration.rs#L247).
- `drasi_computation_contracts::telemetry::registration::MetricRegistrationState` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L284).
- `drasi_computation_contracts::telemetry::registration::RegistrationLimits` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L13).
- `drasi_computation_contracts::telemetry::registration::Registrations` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L278).
- `drasi_computation_contracts::telemetry::registration::Schema` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L265).
- `drasi_computation_contracts::telemetry::registration::Series` — struct; [source](../../components/computation-contracts/src/telemetry/registration.rs#L272).
- `drasi_computation_contracts::telemetry::scoped_metrics::<local@33>::Disabled` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L33); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::GaugeOperation` — enum; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L355); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::Instrument` — enum; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L259); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::LocalMetricBinding` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L96); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::MetricOwner` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L304); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::Registrations` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L90); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::ScopedCounter` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L318); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::ScopedGauge` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L361); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::ScopedHistogram` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L401); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::ScopedMetricBackend` — trait; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L20); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::ScopedMetricEmitter` — struct; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L24); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::telemetry::scoped_metrics::Series` — type alias; [source](../../components/computation-contracts/src/telemetry/scoped_metrics.rs#L88); conditional: `cfg (feature = "metrics-facade")`.
- `drasi_computation_contracts::workers::Observed` — struct; [source](../../components/computation-contracts/src/workers.rs#L94).
- `drasi_computation_contracts::workers::WorkerAlreadyOwned` — struct; [source](../../components/computation-contracts/src/workers.rs#L134).
- `drasi_computation_contracts::workers::WorkerCleanupError` — enum; [source](../../components/computation-contracts/src/workers.rs#L277).
- `drasi_computation_contracts::workers::WorkerCompletion` — enum; [source](../../components/computation-contracts/src/workers.rs#L270).
- `drasi_computation_contracts::workers::WorkerPanicObserver` — type alias; [source](../../components/computation-contracts/src/workers.rs#L18).
- `drasi_computation_contracts::workers::WorkerPanicScope` — struct; [source](../../components/computation-contracts/src/workers.rs#L30).
- `drasi_core::computation::ComputationFutureResult` — struct; [source](../../core/src/computation/mod.rs#L63); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::ComputationQueryError` — enum; [source](../../core/src/computation/mod.rs#L68); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::Result` — type alias; [source](../../core/src/computation/mod.rs#L92); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::group_outbox::GroupOutbox` — struct; [source](../../core/src/computation/group_outbox.rs#L10); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::indexes::ComputationIndexProvider` — trait; [source](../../core/src/computation/indexes.rs#L207); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::indexes::ComputationIndexes` — struct; [source](../../core/src/computation/indexes.rs#L58); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::indexes::ComputationResource` — struct; [source](../../core/src/computation/indexes.rs#L26); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::indexes::ComputationResourceCleanup` — trait; [source](../../core/src/computation/indexes.rs#L241); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::indexes::InMemoryComputationProvider` — struct; [source](../../core/src/computation/indexes.rs#L254); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::BlockingFailures` — struct; [source](../../core/src/computation/io_scope.rs#L202); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::BlockingScope` — struct; [source](../../core/src/computation/io_scope.rs#L69); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::CleanupPass` — struct; [source](../../core/src/computation/io_scope.rs#L181); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::Job` — type alias; [source](../../core/src/computation/io_scope.rs#L28); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::ScopeError` — enum; [source](../../core/src/computation/io_scope.rs#L30); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::io_scope::Work` — struct; [source](../../core/src/computation/io_scope.rs#L38); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::observation::QueryObservation` — trait; [source](../../core/src/computation/observation.rs#L22); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::observation::QueryObserver` — trait; [source](../../core/src/computation/observation.rs#L12); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::observation::QueryOperation` — enum; [source](../../core/src/computation/observation.rs#L6); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::operation::ComputationTransaction` — struct; [source](../../core/src/computation/operation.rs#L116); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::operation::ComputationTransactionRetirement` — struct; [source](../../core/src/computation/operation.rs#L401); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::operation::PendingOperation` — struct; [source](../../core/src/computation/operation.rs#L25); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::operation::RetirementGate` — type alias; [source](../../core/src/computation/operation.rs#L392); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::query_adapter::ComputationQuery` — struct; [source](../../core/src/computation/query_adapter.rs#L32); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::query_adapter::QueryInputBatch` — struct; [source](../../core/src/computation/query_adapter.rs#L44); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::query_adapter::ScheduledQueue` — struct; [source](../../core/src/computation/query_adapter.rs#L157); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::scoped_index::ScopedIndex` — struct; [source](../../core/src/computation/scoped_index.rs#L38); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction::AtomicResultTransaction` — struct; [source](../../core/src/computation/transaction.rs#L59); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction::TransactionDomain` — struct; [source](../../core/src/computation/transaction.rs#L19); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::ActiveOperation` — struct; [source](../../core/src/computation/transaction_group.rs#L384); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::ComputationTransactionGroup` — struct; [source](../../core/src/computation/transaction_group.rs#L98); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::Group` — struct; [source](../../core/src/computation/transaction_group.rs#L55); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::GroupSession` — struct; [source](../../core/src/computation/transaction_group.rs#L377); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::Members` — struct; [source](../../core/src/computation/transaction_group.rs#L47); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::RetirementGate` — type alias; [source](../../core/src/computation/transaction_group.rs#L53); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::TransactionGroupContext` — struct; [source](../../core/src/computation/transaction_group.rs#L206); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::TransactionGroupError` — enum; [source](../../core/src/computation/transaction_group.rs#L21); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::TransactionGroupMutation` — trait; [source](../../core/src/computation/transaction_group.rs#L190); conditional: `cfg (feature = "computation")`.
- `drasi_core::computation::transaction_group::TransactionGroupRetirement` — struct; [source](../../core/src/computation/transaction_group.rs#L112); conditional: `cfg (feature = "computation")`.
- `drasi_core::evaluation::context::ChangeContext` — struct; [source](../../core/src/evaluation/context.rs#L180).
- `drasi_core::evaluation::context::ExpressionEvaluationContext` — struct; [source](../../core/src/evaluation/context.rs#L45).
- `drasi_core::evaluation::context::SideEffects` — enum; [source](../../core/src/evaluation/context.rs#L37).
- `drasi_core::evaluation::expressions::ExpressionEvaluator` — struct; [source](../../core/src/evaluation/expressions/mod.rs#L45).
- `drasi_core::evaluation::expressions::LogicalOperator` — enum; [source](../../core/src/evaluation/expressions/mod.rs#L50).
- `drasi_core::evaluation::functions::AggregatingFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L77).
- `drasi_core::evaluation::functions::ContextMutatorFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L107).
- `drasi_core::evaluation::functions::Function` — enum; [source](../../core/src/evaluation/functions/mod.rs#L50).
- `drasi_core::evaluation::functions::FunctionRegistry` — struct; [source](../../core/src/evaluation/functions/mod.rs#L116).
- `drasi_core::evaluation::functions::LazyScalarFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L67).
- `drasi_core::evaluation::functions::ScalarFunction` — trait; [source](../../core/src/evaluation/functions/mod.rs#L57).
- `drasi_core::evaluation::functions::aggregation::Accumulator` — enum; [source](../../core/src/evaluation/functions/aggregation/mod.rs#L65).
- `drasi_core::evaluation::functions::aggregation::RegisterAggregationFunctions` — trait; [source](../../core/src/evaluation/functions/aggregation/mod.rs#L42).
- `drasi_core::evaluation::functions::aggregation::avg::Avg` — struct; [source](../../core/src/evaluation/functions/aggregation/avg.rs#L35).
- `drasi_core::evaluation::functions::aggregation::collect::Collect` — struct; [source](../../core/src/evaluation/functions/aggregation/collect.rs#L31).
- `drasi_core::evaluation::functions::aggregation::count::Count` — struct; [source](../../core/src/evaluation/functions/aggregation/count.rs#L32).
- `drasi_core::evaluation::functions::aggregation::last::AggregatingLast` — struct; [source](../../core/src/evaluation/functions/aggregation/last.rs#L31).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::LazySortedSet` — struct; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L35).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::SortedSetChangeLog` — type alias; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L33).
- `drasi_core::evaluation::functions::aggregation::lazy_sorted_set::SortedSetEntryCount` — struct; [source](../../core/src/evaluation/functions/aggregation/lazy_sorted_set.rs#L27).
- `drasi_core::evaluation::functions::aggregation::linear_gradient::LinearGradient` — struct; [source](../../core/src/evaluation/functions/aggregation/linear_gradient.rs#L34).
- `drasi_core::evaluation::functions::aggregation::max::Max` — struct; [source](../../core/src/evaluation/functions/aggregation/max.rs#L40).
- `drasi_core::evaluation::functions::aggregation::min::Min` — struct; [source](../../core/src/evaluation/functions/aggregation/min.rs#L38).
- `drasi_core::evaluation::functions::aggregation::sum::Sum` — struct; [source](../../core/src/evaluation/functions/aggregation/sum.rs#L34).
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
- `drasi_core::evaluation::functions::cypher_scalar::to_boolean::ToBooleanOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_boolean.rs#L67).
- `drasi_core::evaluation::functions::cypher_scalar::to_float::ToFloat` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_float.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_float::ToFloatOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_float.rs#L71).
- `drasi_core::evaluation::functions::cypher_scalar::to_integer::ToInteger` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_integer.rs#L22).
- `drasi_core::evaluation::functions::cypher_scalar::to_integer::ToIntegerOrNull` — struct; [source](../../core/src/evaluation/functions/cypher_scalar/to_integer.rs#L78).
- `drasi_core::evaluation::functions::drasi::max::DrasiMax` — struct; [source](../../core/src/evaluation/functions/drasi/max.rs#L22).
- `drasi_core::evaluation::functions::drasi::min::DrasiMin` — struct; [source](../../core/src/evaluation/functions/drasi/min.rs#L22).
- `drasi_core::evaluation::functions::drasi::stdevp::DrasiStdevP` — struct; [source](../../core/src/evaluation/functions/drasi/stdevp.rs#L23).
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
- `drasi_core::evaluation::functions::list::reduce::Reduce` — struct; [source](../../core/src/evaluation/functions/list/reduce.rs#L29).
- `drasi_core::evaluation::functions::list::tail::Tail` — struct; [source](../../core/src/evaluation/functions/list/tail.rs#L22).
- `drasi_core::evaluation::functions::metadata::ChangeDateTime` — struct; [source](../../core/src/evaluation/functions/metadata.rs#L53).
- `drasi_core::evaluation::functions::metadata::ElementId` — struct; [source](../../core/src/evaluation/functions/metadata.rs#L24).
- `drasi_core::evaluation::functions::numeric::abs::Abs` — struct; [source](../../core/src/evaluation/functions/numeric/abs.rs#L23).
- `drasi_core::evaluation::functions::numeric::ceil::Ceil` — struct; [source](../../core/src/evaluation/functions/numeric/ceil.rs#L23).
- `drasi_core::evaluation::functions::numeric::floor::Floor` — struct; [source](../../core/src/evaluation/functions/numeric/floor.rs#L23).
- `drasi_core::evaluation::functions::numeric::numeric_round::Round` — struct; [source](../../core/src/evaluation/functions/numeric/numeric_round.rs#L27).
- `drasi_core::evaluation::functions::numeric::random::Rand` — struct; [source](../../core/src/evaluation/functions/numeric/random.rs#L24).
- `drasi_core::evaluation::functions::numeric::sign::Sign` — struct; [source](../../core/src/evaluation/functions/numeric/sign.rs#L22).
- `drasi_core::evaluation::functions::past::GetVersionByTimestamp` — struct; [source](../../core/src/evaluation/functions/past/mod.rs#L53).
- `drasi_core::evaluation::functions::past::GetVersionsByTimeRange` — struct; [source](../../core/src/evaluation/functions/past/mod.rs#L126).
- `drasi_core::evaluation::functions::past::RegisterPastFunctions` — trait; [source](../../core/src/evaluation/functions/past/mod.rs#L31).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::Between` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L224).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::DurationFunc` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L30).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InDays` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L860).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InMonths` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L707).
- `drasi_core::evaluation::functions::temporal_duration::temporal_duration::InSeconds` — struct; [source](../../core/src/evaluation/functions/temporal_duration/temporal_duration.rs#L908).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Clock` — enum; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1316).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::ClockFunction` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1330).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::ClockResult` — enum; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L1322).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Date` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L35).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::DateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L523).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::LocalDateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L191).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::LocalTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L114).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Time` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L354).
- `drasi_core::evaluation::functions::temporal_instant::temporal_instant::Truncate` — struct; [source](../../core/src/evaluation/functions/temporal_instant/temporal_instant.rs#L978).
- `drasi_core::evaluation::functions::text::text::LTrim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L106).
- `drasi_core::evaluation::functions::text::text::Left` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L195).
- `drasi_core::evaluation::functions::text::text::RTrim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L134).
- `drasi_core::evaluation::functions::text::text::RandomUUID` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L658).
- `drasi_core::evaluation::functions::text::text::Replace` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L312).
- `drasi_core::evaluation::functions::text::text::Reverse` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L162).
- `drasi_core::evaluation::functions::text::text::Right` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L253).
- `drasi_core::evaluation::functions::text::text::Split` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L361).
- `drasi_core::evaluation::functions::text::text::Substring` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L434).
- `drasi_core::evaluation::functions::text::text::ToLower` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L50).
- `drasi_core::evaluation::functions::text::text::ToString` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L569).
- `drasi_core::evaluation::functions::text::text::ToStringOrNull` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L612).
- `drasi_core::evaluation::functions::text::text::ToUpper` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L22).
- `drasi_core::evaluation::functions::text::text::Trim` — struct; [source](../../core/src/evaluation/functions/text/text.rs#L78).
- `drasi_core::evaluation::functions::trigonometric::cos::Cos` — struct; [source](../../core/src/evaluation/functions/trigonometric/cos.rs#L23).
- `drasi_core::evaluation::functions::trigonometric::degrees::Degrees` — struct; [source](../../core/src/evaluation/functions/trigonometric/degrees.rs#L23).
- `drasi_core::evaluation::functions::trigonometric::pi::Pi` — struct; [source](../../core/src/evaluation/functions/trigonometric/pi.rs#L23).
- `drasi_core::evaluation::functions::trigonometric::radians::Radians` — struct; [source](../../core/src/evaluation/functions/trigonometric/radians.rs#L23).
- `drasi_core::evaluation::functions::trigonometric::sin::Sin` — struct; [source](../../core/src/evaluation/functions/trigonometric/sin.rs#L23).
- `drasi_core::evaluation::functions::trigonometric::tan::Tan` — struct; [source](../../core/src/evaluation/functions/trigonometric/tan.rs#L23).
- `drasi_core::evaluation::instant_query_clock::InstantQueryClock` — struct; [source](../../core/src/evaluation/instant_query_clock.rs#L17).
- `drasi_core::evaluation::parts::QueryPartEvaluator` — struct; [source](../../core/src/evaluation/parts/mod.rs#L57).
- `drasi_core::hashing::spooky::SpookyHasher` — struct; [source](../../core/src/hashing/spooky.rs#L385).
- `drasi_core::in_memory_index::in_memory_checkpoint_store::CheckpointEntry` — struct; [source](../../core/src/in_memory_index/in_memory_checkpoint_store.rs#L32).
- `drasi_core::in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore` — struct; [source](../../core/src/in_memory_index/in_memory_checkpoint_store.rs#L39).
- `drasi_core::in_memory_index::in_memory_element_index::ElementArchive` — struct; [source](../../core/src/in_memory_index/in_memory_element_index.rs#L679).
- `drasi_core::in_memory_index::in_memory_element_index::InMemoryElementIndex` — struct; [source](../../core/src/in_memory_index/in_memory_element_index.rs#L39).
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
- `drasi_core::path_solver::MatchPathSolver` — struct; [source](../../core/src/path_solver/mod.rs#L60).
- `drasi_core::path_solver::MatchSolveContext` — struct; [source](../../core/src/path_solver/mod.rs#L43).
- `drasi_core::path_solver::SolutionStreamCommand` — enum; [source](../../core/src/path_solver/mod.rs#L132).
- `drasi_core::path_solver::SolveDirection` — enum; [source](../../core/src/path_solver/mod.rs#L55).
- `drasi_core::path_solver::solution::MatchPathSolution` — struct; [source](../../core/src/path_solver/solution.rs#L34).
- `drasi_core::path_solver::solution::SolutionSignature` — type alias; [source](../../core/src/path_solver/solution.rs#L32).
- `drasi_core::query::auto_future_queue_consumer::AutoFutureQueueConsumer` — struct; [source](../../core/src/query/auto_future_queue_consumer.rs#L27).
- `drasi_core::query::continuous_query::ContinuousQuery` — struct; [source](../../core/src/query/continuous_query.rs#L41).
- `drasi_core::query::continuous_query::DueFutureResult` — struct; [source](../../core/src/query/continuous_query.rs#L36).
- `drasi_core::query::evaluator::CollapsedAggregationResults` — struct; [source](../../core/src/query/evaluator.rs#L898).
- `drasi_core::query::evaluator::MutationAdmission` — enum; [source](../../core/src/query/evaluator.rs#L62).
- `drasi_core::query::evaluator::QueryEvaluator` — struct; [source](../../core/src/query/evaluator.rs#L47).
- `drasi_core::query::evaluator::SolutionChangesResult` — struct; [source](../../core/src/query/evaluator.rs#L878).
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
- `drasi_core_types::evaluation::FunctionError` — struct; [source](../../core-types/src/evaluation/mod.rs#L55).
- `drasi_core_types::evaluation::FunctionEvaluationError` — enum; [source](../../core-types/src/evaluation/mod.rs#L67).
- `drasi_core_types::evaluation::OutOfRangeType` — enum; [source](../../core-types/src/evaluation/mod.rs#L138).
- `drasi_core_types::evaluation::variable_value::ListRange` — struct; [source](../../core-types/src/evaluation/variable_value/mod.rs#L87).
- `drasi_core_types::evaluation::variable_value::RangeBound` — enum; [source](../../core-types/src/evaluation/variable_value/mod.rs#L99).
- `drasi_core_types::evaluation::variable_value::VariableValue` — enum; [source](../../core-types/src/evaluation/variable_value/mod.rs#L33).
- `drasi_core_types::evaluation::variable_value::duration::Duration` — struct; [source](../../core-types/src/evaluation/variable_value/duration.rs#L20).
- `drasi_core_types::evaluation::variable_value::float::<local@207>::NumberVisitor` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L207).
- `drasi_core_types::evaluation::variable_value::float::Float` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Index` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Type` — struct; [source](../../core-types/src/evaluation/variable_value/index.rs#L126).
- `drasi_core_types::evaluation::variable_value::index::private::Sealed` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L119).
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
- `drasi_core_types::interface::middleware_error::MiddlewareSetupError` — enum; [source](../../core-types/src/interface/middleware_error.rs#L25).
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
- `drasi_core_types::models::element_value::ElementPropertyMap` — struct; [source](../../core-types/src/models/element_value.rs#L367).
- `drasi_core_types::models::element_value::ElementValue` — enum; [source](../../core-types/src/models/element_value.rs#L35).
- `drasi_core_types::models::element_value::TypedElementValue` — struct; [source](../../core-types/src/models/element_value.rs#L102).
- `drasi_core_types::models::element_value::float_image::<local@151>::Bits` — struct; [source](../../core-types/src/models/element_value.rs#L151).
- `drasi_core_types::models::element_value::float_image::<local@167>::Image` — enum; [source](../../core-types/src/models/element_value.rs#L167).
- `drasi_core_types::models::source_change::SourceChange` — enum; [source](../../core-types/src/models/source_change.rs#L24).
- `drasi_core_types::models::source_change::SourceChangeError` — enum; [source](../../core-types/src/models/source_change.rs#L53).
- `drasi_core_types::models::timestamp_range::TimestampBound` — enum; [source](../../core-types/src/models/timestamp_range.rs#L23).
- `drasi_core_types::models::timestamp_range::TimestampRange` — struct; [source](../../core-types/src/models/timestamp_range.rs#L17).
- `drasi_core_types::profiling::OutputDestination` — enum; [source](../../core-types/src/profiling.rs#L294).
- `drasi_core_types::profiling::OutputFormat` — enum; [source](../../core-types/src/profiling.rs#L286).
- `drasi_core_types::profiling::ProfilerReactionConfig` — struct; [source](../../core-types/src/profiling.rs#L276).
- `drasi_core_types::profiling::ProfilingConfig` — struct; [source](../../core-types/src/profiling.rs#L207).
- `drasi_core_types::profiling::ProfilingElapsedSummary` — struct; [source](../../core-types/src/profiling.rs#L195).
- `drasi_core_types::profiling::ProfilingMetadata` — struct; [source](../../core-types/src/profiling.rs#L24).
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
- `drasi_lib::application::bootstrap::ApplicationBootstrapProvider` — struct; [source](../../lib/src/application/bootstrap.rs#L27).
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
- `drasi_lib::builder::Query` — struct; [source](../../lib/src/builder.rs#L572).
- `drasi_lib::component_events::ComponentEvent` — struct; [source](../../lib/src/component_events.rs#L160).
- `drasi_lib::component_events::ComponentEventBroadcastReceiver` — type alias; [source](../../lib/src/component_events.rs#L174).
- `drasi_lib::component_events::ComponentEventBroadcastSender` — type alias; [source](../../lib/src/component_events.rs#L173).
- `drasi_lib::component_events::ComponentEventReceiver` — type alias; [source](../../lib/src/component_events.rs#L177).
- `drasi_lib::component_events::ComponentEventSender` — type alias; [source](../../lib/src/component_events.rs#L175).
- `drasi_lib::component_events::ComponentStatus` — enum; [source](../../lib/src/component_events.rs#L22).
- `drasi_lib::component_events::ComponentType` — enum; [source](../../lib/src/component_events.rs#L10).
- `drasi_lib::component_graph::graph::ComponentGraphView` — struct; [source](../../lib/src/component_graph/graph.rs#L29).
- `drasi_lib::component_graph::node::ComponentKind` — enum; [source](../../lib/src/component_graph/node.rs#L25).
- `drasi_lib::component_graph::node::ComponentNode` — struct; [source](../../lib/src/component_graph/node.rs#L120).
- `drasi_lib::component_graph::node::GraphEdge` — struct; [source](../../lib/src/component_graph/node.rs#L158).
- `drasi_lib::component_graph::node::GraphSnapshot` — struct; [source](../../lib/src/component_graph/node.rs#L144).
- `drasi_lib::component_graph::node::RelationshipKind` — enum; [source](../../lib/src/component_graph/node.rs#L72).
- `drasi_lib::computation::components::ComponentBatch` — struct; [source](../../lib/src/computation/components.rs#L12).
- `drasi_lib::computation::components::ComponentBatchBuilder` — struct; [source](../../lib/src/computation/components.rs#L39).
- `drasi_lib::computation::components::ComponentBatchDeclaration` — type alias; [source](../../lib/src/computation/components.rs#L9).
- `drasi_lib::computation::creation::ComponentIds` — struct; [source](../../lib/src/computation/creation.rs#L6).
- `drasi_lib::computation::instance::ComputationCleanupError` — struct; [source](../../lib/src/computation/instance.rs#L41).
- `drasi_lib::computation::instance::ComputationHandle` — struct; [source](../../lib/src/computation/instance.rs#L503).
- `drasi_lib::computation::instance::ComputationInfo` — struct; [source](../../lib/src/computation/instance.rs#L33).
- `drasi_lib::computation::instance::DriverPublication` — struct; [source](../../lib/src/computation/instance.rs#L203).
- `drasi_lib::computation::instance::DriverState` — enum; [source](../../lib/src/computation/instance.rs#L156).
- `drasi_lib::computation::instance::Entry` — struct; [source](../../lib/src/computation/instance.rs#L231).
- `drasi_lib::computation::instance::GraphLease` — struct; [source](../../lib/src/computation/instance.rs#L164).
- `drasi_lib::computation::instance::GraphSlot` — struct; [source](../../lib/src/computation/instance.rs#L163).
- `drasi_lib::computation::instance::InstanceGraph` — struct; [source](../../lib/src/computation/instance.rs#L607).
- `drasi_lib::computation::instance::InstanceLifecycle` — struct; [source](../../lib/src/computation/instance.rs#L597).
- `drasi_lib::computation::instance::PendingComponents` — struct; [source](../../lib/src/computation/instance.rs#L912).
- `drasi_lib::computation::instance::RejectedComputations` — struct; [source](../../lib/src/computation/instance.rs#L103).
- `drasi_lib::computation::instance::StartupCancellation` — struct; [source](../../lib/src/computation/instance.rs#L667).
- `drasi_lib::computation::instance_ops::InstanceConfigurationSnapshot` — struct; [source](../../lib/src/computation/instance_ops.rs#L19).
- `drasi_lib::computation::runtime::InitialDeclarations` — struct; [source](../../lib/src/computation/runtime/mod.rs#L41).
- `drasi_lib::computation::runtime::Runtime` — struct; [source](../../lib/src/computation/runtime/mod.rs#L186).
- `drasi_lib::computation::runtime::events::ComponentKinds` — struct; [source](../../lib/src/computation/runtime/events.rs#L30).
- `drasi_lib::computation::runtime::events::Events` — struct; [source](../../lib/src/computation/runtime/events.rs#L22).
- `drasi_lib::computation::runtime::managed::ManagedQueryContext` — struct; [source](../../lib/src/computation/runtime/managed.rs#L7).
- `drasi_lib::computation::runtime::managed::QueryInputDeclaration` — struct; [source](../../lib/src/computation/runtime/managed.rs#L12).
- `drasi_lib::computation::runtime::native_query::NativeQuery` — struct; [source](../../lib/src/computation/runtime/native_query.rs#L849).
- `drasi_lib::computation::runtime::native_query::NativeQueryUpdate` — struct; [source](../../lib/src/computation/runtime/native_query.rs#L359).
- `drasi_lib::computation::runtime::native_query::NativeReceiver` — struct; [source](../../lib/src/computation/runtime/native_query.rs#L1009).
- `drasi_lib::computation::runtime::native_query::QueryResultReader` — struct; [source](../../lib/src/computation/runtime/native_query.rs#L1032).
- `drasi_lib::computation::v1::bootstrap_ports::BindingReceiver` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L50).
- `drasi_lib::computation::v1::bootstrap_ports::BootstrapInputEdge` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L23).
- `drasi_lib::computation::v1::bootstrap_ports::BootstrapOutputEdge` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L35).
- `drasi_lib::computation::v1::bootstrap_ports::BootstrapPorts` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L156).
- `drasi_lib::computation::v1::bootstrap_ports::BoundInput` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L121).
- `drasi_lib::computation::v1::bootstrap_ports::BoundOutput` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L132).
- `drasi_lib::computation::v1::bootstrap_ports::ReadLifetime` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L86).
- `drasi_lib::computation::v1::bootstrap_ports::ReadProgress` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L44).
- `drasi_lib::computation::v1::bootstrap_ports::SharedReceiver` — type alias; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L54).
- `drasi_lib::computation::v1::bootstrap_ports::StateDelivery` — enum; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L140).
- `drasi_lib::computation::v1::bootstrap_ports::Table` — struct; [source](../../lib/src/computation/v1/bootstrap_ports.rs#L149).
- `drasi_lib::computation::v1::bootstrap_window::Held` — struct; [source](../../lib/src/computation/v1/bootstrap_window.rs#L36).
- `drasi_lib::computation::v1::bootstrap_window::Phase` — enum; [source](../../lib/src/computation/v1/bootstrap_window.rs#L20).
- `drasi_lib::computation::v1::bootstrap_window::Receiver` — struct; [source](../../lib/src/computation/v1/bootstrap_window.rs#L239).
- `drasi_lib::computation::v1::bootstrap_window::Sender` — struct; [source](../../lib/src/computation/v1/bootstrap_window.rs#L209).
- `drasi_lib::computation::v1::bootstrap_window::Window` — struct; [source](../../lib/src/computation/v1/bootstrap_window.rs#L43).
- `drasi_lib::computation::v1::bootstrap_window::WindowGap` — struct; [source](../../lib/src/computation/v1/bootstrap_window.rs#L28).
- `drasi_lib::computation::v1::bounded_pipe::<local@67>::ObservedControl` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L67).
- `drasi_lib::computation::v1::bounded_pipe::BoundedPipe` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L481).
- `drasi_lib::computation::v1::bounded_pipe::BoundedPipeConfig` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L182).
- `drasi_lib::computation::v1::bounded_pipe::ByteBoundedPipeConfig` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L213).
- `drasi_lib::computation::v1::bounded_pipe::ByteBudget` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L297).
- `drasi_lib::computation::v1::bounded_pipe::ByteEnvelope` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L302).
- `drasi_lib::computation::v1::bounded_pipe::Closure` — enum; [source](../../lib/src/computation/v1/bounded_pipe.rs#L344).
- `drasi_lib::computation::v1::bounded_pipe::Control` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L351).
- `drasi_lib::computation::v1::bounded_pipe::PipeControl` — trait; [source](../../lib/src/computation/v1/bounded_pipe.rs#L33).
- `drasi_lib::computation::v1::bounded_pipe::PipeProvider` — trait; [source](../../lib/src/computation/v1/bounded_pipe.rs#L106).
- `drasi_lib::computation::v1::bounded_pipe::ProvidedPipe` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L56).
- `drasi_lib::computation::v1::bounded_pipe::Queue` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L496).
- `drasi_lib::computation::v1::bounded_pipe::QueuedEnvelope` — trait; [source](../../lib/src/computation/v1/bounded_pipe.rs#L263).
- `drasi_lib::computation::v1::bounded_pipe::Receiver` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L430).
- `drasi_lib::computation::v1::bounded_pipe::Sender` — struct; [source](../../lib/src/computation/v1/bounded_pipe.rs#L383).
- `drasi_lib::computation::v1::broadcast_pipe::BroadcastLagPolicy` — enum; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L30).
- `drasi_lib::computation::v1::broadcast_pipe::BroadcastPipe` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L202).
- `drasi_lib::computation::v1::broadcast_pipe::BroadcastPipeConfig` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L37).
- `drasi_lib::computation::v1::broadcast_pipe::Queue` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L67).
- `drasi_lib::computation::v1::broadcast_pipe::Receiver` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L162).
- `drasi_lib::computation::v1::broadcast_pipe::Sender` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L130).
- `drasi_lib::computation::v1::broadcast_pipe::Shared` — struct; [source](../../lib/src/computation/v1/broadcast_pipe.rs#L74).
- `drasi_lib::computation::v1::component::ComponentManagement` — trait; [source](../../lib/src/computation/v1/component.rs#L184).
- `drasi_lib::computation::v1::component::ComponentUpdateDirective` — struct; [source](../../lib/src/computation/v1/component.rs#L30).
- `drasi_lib::computation::v1::component::ComputationBootstrapper` — trait; [source](../../lib/src/computation/v1/component.rs#L218).
- `drasi_lib::computation::v1::component::ComputationComponent` — trait; [source](../../lib/src/computation/v1/component.rs#L41).
- `drasi_lib::computation::v1::component::ComputationService` — trait; [source](../../lib/src/computation/v1/component.rs#L210).
- `drasi_lib::computation::v1::component::EnvelopeSink` — trait; [source](../../lib/src/computation/v1/component.rs#L320).
- `drasi_lib::computation::v1::component::EnvelopeSource` — trait; [source](../../lib/src/computation/v1/component.rs#L224).
- `drasi_lib::computation::v1::component::ObserverDelivery` — trait; [source](../../lib/src/computation/v1/component.rs#L380).
- `drasi_lib::computation::v1::component::Transformer` — trait; [source](../../lib/src/computation/v1/component.rs#L250).
- `drasi_lib::computation::v1::component::WorkerFailures` — trait; [source](../../lib/src/computation/v1/component.rs#L366).
- `drasi_lib::computation::v1::component_state::Backend` — enum; [source](../../lib/src/computation/v1/component_state.rs#L172).
- `drasi_lib::computation::v1::component_state::ComponentState` — struct; [source](../../lib/src/computation/v1/component_state.rs#L180).
- `drasi_lib::computation::v1::component_state::Directory` — struct; [source](../../lib/src/computation/v1/component_state.rs#L34).
- `drasi_lib::computation::v1::composite_bootstrap::CompositeBootstrapProvider` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L192).
- `drasi_lib::computation::v1::composite_bootstrap::Control` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L187).
- `drasi_lib::computation::v1::composite_bootstrap::Cursor` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L546).
- `drasi_lib::computation::v1::composite_bootstrap::Lifecycle` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L180).
- `drasi_lib::computation::v1::composite_bootstrap::Member` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L41).
- `drasi_lib::computation::v1::composite_bootstrap::MemberState` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L47).
- `drasi_lib::computation::v1::composite_bootstrap::NamespacedState` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L124).
- `drasi_lib::computation::v1::composite_bootstrap::Operation` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L168).
- `drasi_lib::computation::v1::composite_bootstrap::Retirement` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L813).
- `drasi_lib::computation::v1::composite_bootstrap::Run` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L149).
- `drasi_lib::computation::v1::composite_bootstrap::SnapshotStream` — type alias; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L39).
- `drasi_lib::computation::v1::composite_bootstrap::StateRecord` — struct; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L54).
- `drasi_lib::computation::v1::composite_bootstrap::StateScope` — enum; [source](../../lib/src/computation/v1/composite_bootstrap.rs#L109).
- `drasi_lib::computation::v1::consumer_progress::ConsumerProgressSet` — struct; [source](../../lib/src/computation/v1/consumer_progress.rs#L16).
- `drasi_lib::computation::v1::consumer_progress::Subscription` — struct; [source](../../lib/src/computation/v1/consumer_progress.rs#L119).
- `drasi_lib::computation::v1::consumer_recovery::CheckpointRecord` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L214).
- `drasi_lib::computation::v1::consumer_recovery::CheckpointedSink` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L992).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerCheckpoint` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L64).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerProgressResource` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L429).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerProgressStore` — trait; [source](../../lib/src/computation/v1/consumer_recovery.rs#L34).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerRecoveryAction` — enum; [source](../../lib/src/computation/v1/consumer_recovery.rs#L445).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerRecoveryDecision` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L452).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerRecoveryError` — enum; [source](../../lib/src/computation/v1/consumer_recovery.rs#L73).
- `drasi_lib::computation::v1::consumer_recovery::ConsumerRecoveryPolicy` — enum; [source](../../lib/src/computation/v1/consumer_recovery.rs#L438).
- `drasi_lib::computation::v1::consumer_recovery::IndexConsumerProgress` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L221).
- `drasi_lib::computation::v1::consumer_recovery::MemoryConsumerProgress` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L157).
- `drasi_lib::computation::v1::consumer_recovery::QueryReplayFactory` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L1329).
- `drasi_lib::computation::v1::consumer_recovery::QueryReplayTransformer` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L551).
- `drasi_lib::computation::v1::consumer_recovery::QueryResultsResource` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L430).
- `drasi_lib::computation::v1::consumer_recovery::ReplayWakeup` — struct; [source](../../lib/src/computation/v1/consumer_recovery.rs#L518).
- `drasi_lib::computation::v1::control::ComponentControl` — struct; [source](../../lib/src/computation/v1/control.rs#L133).
- `drasi_lib::computation::v1::control::ControlDirection` — enum; [source](../../lib/src/computation/v1/control.rs#L54).
- `drasi_lib::computation::v1::control::ControlError` — enum; [source](../../lib/src/computation/v1/control.rs#L103).
- `drasi_lib::computation::v1::control::ControlHandler` — trait; [source](../../lib/src/computation/v1/control.rs#L329).
- `drasi_lib::computation::v1::control::ControlNotification` — enum; [source](../../lib/src/computation/v1/control.rs#L61).
- `drasi_lib::computation::v1::control::ControlPlane` — struct; [source](../../lib/src/computation/v1/control.rs#L447).
- `drasi_lib::computation::v1::control::ControlTopologyCommit` — struct; [source](../../lib/src/computation/v1/control.rs#L458).
- `drasi_lib::computation::v1::control::Endpoint` — struct; [source](../../lib/src/computation/v1/control.rs#L342).
- `drasi_lib::computation::v1::control::PayloadBudget` — struct; [source](../../lib/src/computation/v1/control.rs#L918).
- `drasi_lib::computation::v1::control::PeerMessage` — struct; [source](../../lib/src/computation/v1/control.rs#L83).
- `drasi_lib::computation::v1::control::ReadinessObserver` — type alias; [source](../../lib/src/computation/v1/control.rs#L456).
- `drasi_lib::computation::v1::control::State` — struct; [source](../../lib/src/computation/v1/control.rs#L349).
- `drasi_lib::computation::v1::control::Target` — enum; [source](../../lib/src/computation/v1/control.rs#L357).
- `drasi_lib::computation::v1::delivery::DeliveryAttempt` — enum; [source](../../lib/src/computation/v1/delivery.rs#L102).
- `drasi_lib::computation::v1::delivery::DeliveryError` — enum; [source](../../lib/src/computation/v1/delivery.rs#L113).
- `drasi_lib::computation::v1::delivery::DeliveryMode` — enum; [source](../../lib/src/computation/v1/delivery.rs#L74).
- `drasi_lib::computation::v1::delivery::DeliveryOptions` — struct; [source](../../lib/src/computation/v1/delivery.rs#L38).
- `drasi_lib::computation::v1::delivery::DeliveryProgress` — struct; [source](../../lib/src/computation/v1/delivery.rs#L169).
- `drasi_lib::computation::v1::delivery::DeliveryRunner` — struct; [source](../../lib/src/computation/v1/delivery.rs#L325).
- `drasi_lib::computation::v1::delivery::DeliveryTarget` — enum; [source](../../lib/src/computation/v1/delivery.rs#L88).
- `drasi_lib::computation::v1::delivery::Ledger` — struct; [source](../../lib/src/computation/v1/delivery.rs#L179).
- `drasi_lib::computation::v1::delivery::Receipt` — struct; [source](../../lib/src/computation/v1/delivery.rs#L150).
- `drasi_lib::computation::v1::delivery::StreamProgress` — struct; [source](../../lib/src/computation/v1/delivery.rs#L159).
- `drasi_lib::computation::v1::delivery::TransactionalDeliveryHandler` — trait; [source](../../lib/src/computation/v1/delivery.rs#L59).
- `drasi_lib::computation::v1::delivery::retirement::ConsumerDeliveryResource` — struct; [source](../../lib/src/computation/v1/delivery/retirement.rs#L10).
- `drasi_lib::computation::v1::delivery::retirement::DeliveryRetirement` — struct; [source](../../lib/src/computation/v1/delivery/retirement.rs#L113).
- `drasi_lib::computation::v1::delivery::retirement::DeliveryRetirementState` — struct; [source](../../lib/src/computation/v1/delivery/retirement.rs#L24).
- `drasi_lib::computation::v1::delivery::retirement::State` — struct; [source](../../lib/src/computation/v1/delivery/retirement.rs#L16).
- `drasi_lib::computation::v1::entities::ComponentEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L120).
- `drasi_lib::computation::v1::entities::ComponentEntityConstruction` — enum; [source](../../lib/src/computation/v1/entities.rs#L106).
- `drasi_lib::computation::v1::entities::ComputationTopology` — struct; [source](../../lib/src/computation/v1/entities.rs#L350).
- `drasi_lib::computation::v1::entities::GraphEntity` — enum; [source](../../lib/src/computation/v1/entities.rs#L280).
- `drasi_lib::computation::v1::entities::GraphEntityId` — enum; [source](../../lib/src/computation/v1/entities.rs#L28).
- `drasi_lib::computation::v1::entities::GraphEntityKind` — enum; [source](../../lib/src/computation/v1/entities.rs#L97).
- `drasi_lib::computation::v1::entities::GraphEntityLink` — struct; [source](../../lib/src/computation/v1/entities.rs#L343).
- `drasi_lib::computation::v1::entities::GraphEntityLinkKind` — enum; [source](../../lib/src/computation/v1/entities.rs#L302).
- `drasi_lib::computation::v1::entities::PipeEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L197).
- `drasi_lib::computation::v1::entities::PipeRepresentation` — enum; [source](../../lib/src/computation/v1/entities.rs#L190).
- `drasi_lib::computation::v1::entities::PluginEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L157).
- `drasi_lib::computation::v1::entities::PluginFamilyEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L171).
- `drasi_lib::computation::v1::entities::ResourceEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L149).
- `drasi_lib::computation::v1::entities::SubscriptionPipeEntity` — struct; [source](../../lib/src/computation/v1/entities.rs#L238).
- `drasi_lib::computation::v1::feedback::Activity` — struct; [source](../../lib/src/computation/v1/feedback.rs#L28).
- `drasi_lib::computation::v1::feedback::State` — struct; [source](../../lib/src/computation/v1/feedback.rs#L20).
- `drasi_lib::computation::v1::feedback::Work` — struct; [source](../../lib/src/computation/v1/feedback.rs#L34).
- `drasi_lib::computation::v1::graph::Component` — enum; [source](../../lib/src/computation/v1/graph.rs#L528).
- `drasi_lib::computation::v1::graph::ComputationGraph` — struct; [source](../../lib/src/computation/v1/graph.rs#L1895).
- `drasi_lib::computation::v1::graph::ComputationGraphBuilder` — struct; [source](../../lib/src/computation/v1/graph.rs#L828).
- `drasi_lib::computation::v1::graph::DeliveryWork` — struct; [source](../../lib/src/computation/v1/graph.rs#L2966).
- `drasi_lib::computation::v1::graph::EdgeDefinition` — struct; [source](../../lib/src/computation/v1/graph.rs#L410).
- `drasi_lib::computation::v1::graph::EdgeSnapshot` — struct; [source](../../lib/src/computation/v1/graph.rs#L434).
- `drasi_lib::computation::v1::graph::Endpoint` — struct; [source](../../lib/src/computation/v1/graph.rs#L398).
- `drasi_lib::computation::v1::graph::FlowProgress` — struct; [source](../../lib/src/computation/v1/graph.rs#L2941).
- `drasi_lib::computation::v1::graph::GraphControl` — struct; [source](../../lib/src/computation/v1/graph.rs#L1758).
- `drasi_lib::computation::v1::graph::GraphError` — enum; [source](../../lib/src/computation/v1/graph.rs#L69).
- `drasi_lib::computation::v1::graph::GraphResult` — type alias; [source](../../lib/src/computation/v1/graph.rs#L67).
- `drasi_lib::computation::v1::graph::GraphRun` — struct; [source](../../lib/src/computation/v1/graph.rs#L2572).
- `drasi_lib::computation::v1::graph::GraphSnapshot` — struct; [source](../../lib/src/computation/v1/graph.rs#L445).
- `drasi_lib::computation::v1::graph::GraphState` — enum; [source](../../lib/src/computation/v1/graph.rs#L382).
- `drasi_lib::computation::v1::graph::Incoming` — struct; [source](../../lib/src/computation/v1/graph.rs#L2733).
- `drasi_lib::computation::v1::graph::NodeSnapshot` — struct; [source](../../lib/src/computation/v1/graph.rs#L422).
- `drasi_lib::computation::v1::graph::NodeWorkBudget` — struct; [source](../../lib/src/computation/v1/graph.rs#L3221).
- `drasi_lib::computation::v1::graph::Outgoing` — struct; [source](../../lib/src/computation/v1/graph.rs#L2745).
- `drasi_lib::computation::v1::graph::PendingInput` — struct; [source](../../lib/src/computation/v1/graph.rs#L2994).
- `drasi_lib::computation::v1::graph::PipeGuard` — struct; [source](../../lib/src/computation/v1/graph.rs#L2705).
- `drasi_lib::computation::v1::graph::SourceRouting` — struct; [source](../../lib/src/computation/v1/graph.rs#L3213).
- `drasi_lib::computation::v1::graph::TransformerCall` — enum; [source](../../lib/src/computation/v1/graph.rs#L3763).
- `drasi_lib::computation::v1::graph::addition::ComponentAddition` — struct; [source](../../lib/src/computation/v1/graph/addition.rs#L257).
- `drasi_lib::computation::v1::graph::addition::ComponentHandle` — struct; [source](../../lib/src/computation/v1/graph/addition.rs#L362).
- `drasi_lib::computation::v1::graph::addition::RejectedAddition` — struct; [source](../../lib/src/computation/v1/graph/addition.rs#L23).
- `drasi_lib::computation::v1::graph::addition::RejectedResources` — struct; [source](../../lib/src/computation/v1/graph/addition.rs#L111).
- `drasi_lib::computation::v1::graph::configuration::CapturedComponentConfiguration` — enum; [source](../../lib/src/computation/v1/graph/configuration.rs#L17).
- `drasi_lib::computation::v1::graph::configuration::GraphConfigurationSnapshot` — struct; [source](../../lib/src/computation/v1/graph/configuration.rs#L33).
- `drasi_lib::computation::v1::graph::consumer_progress::Validation` — struct; [source](../../lib/src/computation/v1/graph/consumer_progress.rs#L11).
- `drasi_lib::computation::v1::graph::controller::Active` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2223).
- `drasi_lib::computation::v1::graph::controller::Command` — enum; [source](../../lib/src/computation/v1/graph/controller.rs#L620).
- `drasi_lib::computation::v1::graph::controller::CommandReceiver` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L891).
- `drasi_lib::computation::v1::graph::controller::CommandSender` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L880).
- `drasi_lib::computation::v1::graph::controller::Completion` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2237).
- `drasi_lib::computation::v1::graph::controller::ContextualCommand` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L886).
- `drasi_lib::computation::v1::graph::controller::ControlCompletion` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2741).
- `drasi_lib::computation::v1::graph::controller::DrainCompletion` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2436).
- `drasi_lib::computation::v1::graph::controller::DrainReply` — enum; [source](../../lib/src/computation/v1/graph/controller.rs#L2394).
- `drasi_lib::computation::v1::graph::controller::Draining` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2412).
- `drasi_lib::computation::v1::graph::controller::ExecutionTasks` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2748).
- `drasi_lib::computation::v1::graph::controller::FeedbackDrain` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2422).
- `drasi_lib::computation::v1::graph::controller::HandleRequest` — enum; [source](../../lib/src/computation/v1/graph/controller.rs#L2442).
- `drasi_lib::computation::v1::graph::controller::HookScopes` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2139).
- `drasi_lib::computation::v1::graph::controller::Instance` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L77).
- `drasi_lib::computation::v1::graph::controller::InstanceLease` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L416).
- `drasi_lib::computation::v1::graph::controller::InstanceSlot` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L49).
- `drasi_lib::computation::v1::graph::controller::MetadataChange` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L421).
- `drasi_lib::computation::v1::graph::controller::Operation` — enum; [source](../../lib/src/computation/v1/graph/controller.rs#L2186).
- `drasi_lib::computation::v1::graph::controller::Operations` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L3610).
- `drasi_lib::computation::v1::graph::controller::PeerDriver` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L3477).
- `drasi_lib::computation::v1::graph::controller::PendingActivation` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2332).
- `drasi_lib::computation::v1::graph::controller::PendingHandleRequest` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L7373).
- `drasi_lib::computation::v1::graph::controller::ProvidedBinding` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2780).
- `drasi_lib::computation::v1::graph::controller::ReconciliationReservation` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L3660).
- `drasi_lib::computation::v1::graph::controller::Retirement` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2123).
- `drasi_lib::computation::v1::graph::controller::RetirementCompletion` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L3360).
- `drasi_lib::computation::v1::graph::controller::Starting` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2320).
- `drasi_lib::computation::v1::graph::controller::StopReply` — enum; [source](../../lib/src/computation/v1/graph/controller.rs#L2364).
- `drasi_lib::computation::v1::graph::controller::Stopping` — struct; [source](../../lib/src/computation/v1/graph/controller.rs#L2356).
- `drasi_lib::computation::v1::graph::controller::reconcile::DesiredMutation` — enum; [source](../../lib/src/computation/v1/graph/reconcile.rs#L32).
- `drasi_lib::computation::v1::graph::controller::reconcile::PreparationSnapshot` — struct; [source](../../lib/src/computation/v1/graph/reconcile.rs#L1752).
- `drasi_lib::computation::v1::graph::controller::reconcile::Prepared` — struct; [source](../../lib/src/computation/v1/graph/reconcile.rs#L1741).
- `drasi_lib::computation::v1::graph::controller::reconcile::ReconciliationPreview` — struct; [source](../../lib/src/computation/v1/graph/reconcile.rs#L76).
- `drasi_lib::computation::v1::graph::controller::reconcile::ReconciliationReport` — struct; [source](../../lib/src/computation/v1/graph/reconcile.rs#L223).
- `drasi_lib::computation::v1::graph::execution::GraphIdentity` — struct; [source](../../lib/src/computation/v1/graph/execution.rs#L165).
- `drasi_lib::computation::v1::graph::execution::Identity` — struct; [source](../../lib/src/computation/v1/graph/execution.rs#L31).
- `drasi_lib::computation::v1::graph::execution::ResourceIdentity` — struct; [source](../../lib/src/computation/v1/graph/execution.rs#L95).
- `drasi_lib::computation::v1::graph::execution::Task` — struct; [source](../../lib/src/computation/v1/graph/execution.rs#L277).
- `drasi_lib::computation::v1::graph::execution::TaskIdentity` — enum; [source](../../lib/src/computation/v1/graph/execution.rs#L158).
- `drasi_lib::computation::v1::graph::execution::Tasks` — struct; [source](../../lib/src/computation/v1/graph/execution.rs#L283).
- `drasi_lib::computation::v1::graph::identity::ComponentConflict` — struct; [source](../../lib/src/computation/v1/graph/identity.rs#L9).
- `drasi_lib::computation::v1::graph::input_progress::Fence` — struct; [source](../../lib/src/computation/v1/graph/input_progress.rs#L274).
- `drasi_lib::computation::v1::graph::input_progress::InputOwner` — enum; [source](../../lib/src/computation/v1/graph/input_progress.rs#L45).
- `drasi_lib::computation::v1::graph::input_progress::InputProgress` — struct; [source](../../lib/src/computation/v1/graph/input_progress.rs#L57).
- `drasi_lib::computation::v1::graph::input_progress::PreparedInput` — struct; [source](../../lib/src/computation/v1/graph/input_progress.rs#L51).
- `drasi_lib::computation::v1::graph::recovery::Coverage` — struct; [source](../../lib/src/computation/v1/graph/recovery.rs#L15).
- `drasi_lib::computation::v1::graph::registry::GraphRegistrySnapshot` — struct; [source](../../lib/src/computation/v1/graph/registry.rs#L40).
- `drasi_lib::computation::v1::graph::registry::MetadataChanges` — struct; [source](../../lib/src/computation/v1/graph/registry.rs#L18).
- `drasi_lib::computation::v1::graph::resource_tasks::Outcome` — type alias; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L38).
- `drasi_lib::computation::v1::graph::resource_tasks::ResourceJob` — struct; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L46).
- `drasi_lib::computation::v1::graph::resource_tasks::ResourceLease` — struct; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L484).
- `drasi_lib::computation::v1::graph::resource_tasks::ResourceOperation` — enum; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L32).
- `drasi_lib::computation::v1::graph::resource_tasks::ResourceTasks` — struct; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L98).
- `drasi_lib::computation::v1::graph::resource_tasks::Value` — struct; [source](../../lib/src/computation/v1/graph/resource_tasks.rs#L40).
- `drasi_lib::computation::v1::graph::retirement::RecoveryFreeze` — struct; [source](../../lib/src/computation/v1/graph/retirement.rs#L36).
- `drasi_lib::computation::v1::graph::retirement::RetirementState` — struct; [source](../../lib/src/computation/v1/graph/retirement.rs#L20).
- `drasi_lib::computation::v1::graph::sink_batching::Flushed` — enum; [source](../../lib/src/computation/v1/graph/sink_batching.rs#L42).
- `drasi_lib::computation::v1::graph::sink_batching::RetainedInput` — struct; [source](../../lib/src/computation/v1/graph/sink_batching.rs#L15).
- `drasi_lib::computation::v1::graph::sink_batching::Settled` — enum; [source](../../lib/src/computation/v1/graph/sink_batching.rs#L50).
- `drasi_lib::computation::v1::graph::sink_batching::SinkBatchState` — struct; [source](../../lib/src/computation/v1/graph/sink_batching.rs#L25).
- `drasi_lib::computation::v1::graph::sink_delivery::FailureAction` — enum; [source](../../lib/src/computation/v1/graph/sink_delivery.rs#L44).
- `drasi_lib::computation::v1::graph::sink_delivery::SinkDeliveryStatus` — struct; [source](../../lib/src/computation/v1/graph/sink_delivery.rs#L104).
- `drasi_lib::computation::v1::graph::sink_delivery::Status` — struct; [source](../../lib/src/computation/v1/graph/sink_delivery.rs#L96).
- `drasi_lib::computation::v1::graph::specification::ComponentCreationError` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L823).
- `drasi_lib::computation::v1::graph::specification::ComponentFactory` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L873).
- `drasi_lib::computation::v1::graph::specification::ComponentSpecification` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L812).
- `drasi_lib::computation::v1::graph::specification::ComponentUpdateContext` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L1130).
- `drasi_lib::computation::v1::graph::specification::ComponentUpdateExecution` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L1145).
- `drasi_lib::computation::v1::graph::specification::ConfigurationField` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L188).
- `drasi_lib::computation::v1::graph::specification::ConfigurationResolver` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L1007).
- `drasi_lib::computation::v1::graph::specification::ConfigurationResolverResource` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L1022).
- `drasi_lib::computation::v1::graph::specification::ConfigurationSchema` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L206).
- `drasi_lib::computation::v1::graph::specification::ConfigurationType` — enum; [source](../../lib/src/computation/v1/graph/specification.rs#L146).
- `drasi_lib::computation::v1::graph::specification::ConfigurationValue` — enum; [source](../../lib/src/computation/v1/graph/specification.rs#L35).
- `drasi_lib::computation::v1::graph::specification::ConstructedComponent` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L847).
- `drasi_lib::computation::v1::graph::specification::ConstructionBindings` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L1154).
- `drasi_lib::computation::v1::graph::specification::ConstructionContext` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L1111).
- `drasi_lib::computation::v1::graph::specification::FactoryDescriptor` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L803).
- `drasi_lib::computation::v1::graph::specification::ResourceCleanup` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L537).
- `drasi_lib::computation::v1::graph::specification::ResourceConstructor` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L542).
- `drasi_lib::computation::v1::graph::specification::ResourceHandle` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L563).
- `drasi_lib::computation::v1::graph::specification::ResourceIdentity` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L575).
- `drasi_lib::computation::v1::graph::specification::ResourceOwnership` — enum; [source](../../lib/src/computation/v1/graph/specification.rs#L522).
- `drasi_lib::computation::v1::graph::specification::ResourceRequirement` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L784).
- `drasi_lib::computation::v1::graph::specification::ResourceRole` — enum; [source](../../lib/src/computation/v1/graph/specification.rs#L503).
- `drasi_lib::computation::v1::graph::specification::ResourceScopeIdentity` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L595).
- `drasi_lib::computation::v1::graph::specification::ResourceSpecification` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L528).
- `drasi_lib::computation::v1::graph::specification::SharedResourceIdentity` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L615).
- `drasi_lib::computation::v1::graph::specification::WeakResourceHandle` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L634).
- `drasi_lib::computation::v1::graph::specification::WeakResourceIdentity` — trait; [source](../../lib/src/computation/v1/graph/specification.rs#L581).
- `drasi_lib::computation::v1::graph::specification::WeakSharedResourceIdentity` — struct; [source](../../lib/src/computation/v1/graph/specification.rs#L585).
- `drasi_lib::computation::v1::graph::state_lane::ConnectionControl` — struct; [source](../../lib/src/computation/v1/graph/state_lane.rs#L260).
- `drasi_lib::computation::v1::graph::state_lane::StateLane` — struct; [source](../../lib/src/computation/v1/graph/state_lane.rs#L18).
- `drasi_lib::computation::v1::graph::topology::BindingToken` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L27).
- `drasi_lib::computation::v1::graph::topology::ComponentConstruction` — enum; [source](../../lib/src/computation/v1/graph/topology.rs#L69).
- `drasi_lib::computation::v1::graph::topology::DesiredComponent` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L75).
- `drasi_lib::computation::v1::graph::topology::DesiredPipe` — enum; [source](../../lib/src/computation/v1/graph/topology.rs#L45).
- `drasi_lib::computation::v1::graph::topology::DesiredRelationship` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L89).
- `drasi_lib::computation::v1::graph::topology::DesiredTopology` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L97).
- `drasi_lib::computation::v1::graph::topology::FactoryRegistry` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L136).
- `drasi_lib::computation::v1::graph::topology::TopologyBindings` — struct; [source](../../lib/src/computation/v1/graph/topology.rs#L253).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapHandover` — type alias; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L2090).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapProviderComponent` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1928).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapProviderFactory` — type alias; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1673).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapRelay` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L2096).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapReply` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L134).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapSessionItem` — enum; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L314).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapSessionReader` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L368).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapSnapshotServer` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L993).
- `drasi_lib::computation::v1::graph_bootstrap::BootstrapStateIntent` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L328).
- `drasi_lib::computation::v1::graph_bootstrap::Collected` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1127).
- `drasi_lib::computation::v1::graph_bootstrap::Handover` — enum; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1062).
- `drasi_lib::computation::v1::graph_bootstrap::Handovers` — type alias; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1072).
- `drasi_lib::computation::v1::graph_bootstrap::PipeBootstrapProvider` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1142).
- `drasi_lib::computation::v1::graph_bootstrap::Prepared` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1135).
- `drasi_lib::computation::v1::graph_bootstrap::ProducerState` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1074).
- `drasi_lib::computation::v1::graph_bootstrap::ProviderScan` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1680).
- `drasi_lib::computation::v1::graph_bootstrap::ProviderServer` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1713).
- `drasi_lib::computation::v1::graph_bootstrap::ProviderState` — enum; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1704).
- `drasi_lib::computation::v1::graph_bootstrap::ReplyStateSink` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L145).
- `drasi_lib::computation::v1::graph_bootstrap::SavedSessions` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L1082).
- `drasi_lib::computation::v1::graph_bootstrap::SessionState` — struct; [source](../../lib/src/computation/v1/graph_bootstrap.rs#L614).
- `drasi_lib::computation::v1::hooks::ApplyContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L103).
- `drasi_lib::computation::v1::hooks::DisposeContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L93).
- `drasi_lib::computation::v1::hooks::InitializeContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L53).
- `drasi_lib::computation::v1::hooks::PauseContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L71).
- `drasi_lib::computation::v1::hooks::ResumeContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L78).
- `drasi_lib::computation::v1::hooks::StartContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L60).
- `drasi_lib::computation::v1::hooks::StopContext` — struct; [source](../../lib/src/computation/v1/hooks.rs#L85).
- `drasi_lib::computation::v1::inspection::ComputationInspection` — struct; [source](../../lib/src/computation/v1/inspection.rs#L27).
- `drasi_lib::computation::v1::inspection::ComputationInspectionResource` — struct; [source](../../lib/src/computation/v1/inspection.rs#L159).
- `drasi_lib::computation::v1::inspection::ComputationInspector` — struct; [source](../../lib/src/computation/v1/inspection.rs#L60).
- `drasi_lib::computation::v1::inspection::ComputationTopologyFactory` — struct; [source](../../lib/src/computation/v1/inspection.rs#L699).
- `drasi_lib::computation::v1::inspection::ComputationTopologySource` — struct; [source](../../lib/src/computation/v1/inspection.rs#L161).
- `drasi_lib::computation::v1::inspection::History` — struct; [source](../../lib/src/computation/v1/inspection.rs#L44).
- `drasi_lib::computation::v1::inspection::InspectionState` — struct; [source](../../lib/src/computation/v1/inspection.rs#L48).
- `drasi_lib::computation::v1::inspection::PublicationObserver` — trait; [source](../../lib/src/computation/v1/inspection.rs#L54).
- `drasi_lib::computation::v1::inventory::ComputationInventory` — struct; [source](../../lib/src/computation/v1/inventory.rs#L77).
- `drasi_lib::computation::v1::inventory::ComputationScope` — struct; [source](../../lib/src/computation/v1/inventory.rs#L21).
- `drasi_lib::computation::v1::inventory::ComputationScopeOwner` — struct; [source](../../lib/src/computation/v1/inventory.rs#L57).
- `drasi_lib::computation::v1::inventory::ComputationScopeSnapshot` — struct; [source](../../lib/src/computation/v1/inventory.rs#L63).
- `drasi_lib::computation::v1::inventory::ScopedGraphEntityId` — struct; [source](../../lib/src/computation/v1/inventory.rs#L51).
- `drasi_lib::computation::v1::inventory::ScopedGraphEntityLink` — struct; [source](../../lib/src/computation/v1/inventory.rs#L70).
- `drasi_lib::computation::v1::journal_budget::JournalAppend` — struct; [source](../../lib/src/computation/v1/journal_budget.rs#L14).
- `drasi_lib::computation::v1::journal_budget::JournalBudget` — struct; [source](../../lib/src/computation/v1/journal_budget.rs#L8).
- `drasi_lib::computation::v1::lifecycle::ActivationCoupling` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L875).
- `drasi_lib::computation::v1::lifecycle::BindingState` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L143).
- `drasi_lib::computation::v1::lifecycle::BootstrapWindowLimits` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L889).
- `drasi_lib::computation::v1::lifecycle::ComponentFailure` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L479).
- `drasi_lib::computation::v1::lifecycle::ComponentGeneration` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L109).
- `drasi_lib::computation::v1::lifecycle::ComponentHealth` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L135).
- `drasi_lib::computation::v1::lifecycle::ComponentInterrupted` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L210).
- `drasi_lib::computation::v1::lifecycle::ComponentLifecycle` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L124).
- `drasi_lib::computation::v1::lifecycle::ComponentOperationError` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L253).
- `drasi_lib::computation::v1::lifecycle::ComponentPanic` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L179).
- `drasi_lib::computation::v1::lifecycle::ComponentUnwind` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L199).
- `drasi_lib::computation::v1::lifecycle::CreationOutcome` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L676).
- `drasi_lib::computation::v1::lifecycle::DataAvailability` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L152).
- `drasi_lib::computation::v1::lifecycle::DependencyWait` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L518).
- `drasi_lib::computation::v1::lifecycle::DeploymentReport` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L687).
- `drasi_lib::computation::v1::lifecycle::FailureDisposition` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L173).
- `drasi_lib::computation::v1::lifecycle::FailurePhase` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L161).
- `drasi_lib::computation::v1::lifecycle::ForceCancellationReport` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L727).
- `drasi_lib::computation::v1::lifecycle::ForceCancellationResourceUnavailable` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L744).
- `drasi_lib::computation::v1::lifecycle::ForceCancellationScopeError` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L737).
- `drasi_lib::computation::v1::lifecycle::GraphRevision` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L104).
- `drasi_lib::computation::v1::lifecycle::GraphSelection` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L993).
- `drasi_lib::computation::v1::lifecycle::HealthObservation` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L985).
- `drasi_lib::computation::v1::lifecycle::LifecyclePolicy` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L974).
- `drasi_lib::computation::v1::lifecycle::LifecycleReportError` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L750).
- `drasi_lib::computation::v1::lifecycle::LifecycleTimeoutError` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L32).
- `drasi_lib::computation::v1::lifecycle::ObservedComponent` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L569).
- `drasi_lib::computation::v1::lifecycle::ObservedGraph` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L816).
- `drasi_lib::computation::v1::lifecycle::ObservedRelationship` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L659).
- `drasi_lib::computation::v1::lifecycle::ObservedResource` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L866).
- `drasi_lib::computation::v1::lifecycle::OperationDeadline` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L49).
- `drasi_lib::computation::v1::lifecycle::OperationEpoch` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L112).
- `drasi_lib::computation::v1::lifecycle::OperationSummary` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L669).
- `drasi_lib::computation::v1::lifecycle::RealizationState` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L115).
- `drasi_lib::computation::v1::lifecycle::RelationshipPolicy` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L908).
- `drasi_lib::computation::v1::lifecycle::RelationshipProducer` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L828).
- `drasi_lib::computation::v1::lifecycle::RemovalPolicy` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L881).
- `drasi_lib::computation::v1::lifecycle::ResourceRealization` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L858).
- `drasi_lib::computation::v1::lifecycle::ResourceUnwind` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L222).
- `drasi_lib::computation::v1::lifecycle::StartOutcome` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L695).
- `drasi_lib::computation::v1::lifecycle::StartReport` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L705).
- `drasi_lib::computation::v1::lifecycle::StartupSupersededError` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L43).
- `drasi_lib::computation::v1::lifecycle::StopOutcome` — enum; [source](../../lib/src/computation/v1/lifecycle.rs#L712).
- `drasi_lib::computation::v1::lifecycle::StopReport` — struct; [source](../../lib/src/computation/v1/lifecycle.rs#L720).
- `drasi_lib::computation::v1::middleware::MiddlewareTransformer` — struct; [source](../../lib/src/computation/v1/middleware.rs#L257).
- `drasi_lib::computation::v1::middleware::MiddlewareTransformerDefinition` — struct; [source](../../lib/src/computation/v1/middleware.rs#L64).
- `drasi_lib::computation::v1::middleware::MiddlewareTransformerFactory` — struct; [source](../../lib/src/computation/v1/middleware.rs#L731).
- `drasi_lib::computation::v1::middleware::PendingWakeup` — struct; [source](../../lib/src/computation/v1/middleware.rs#L191).
- `drasi_lib::computation::v1::middleware::ProcessingGuard` — struct; [source](../../lib/src/computation/v1/middleware.rs#L174).
- `drasi_lib::computation::v1::middleware_recovery::Configuration` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L66).
- `drasi_lib::computation::v1::middleware_recovery::DurableMiddlewareOptions` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L47).
- `drasi_lib::computation::v1::middleware_recovery::InputReceipt` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L74).
- `drasi_lib::computation::v1::middleware_recovery::JournalRecord` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L136).
- `drasi_lib::computation::v1::middleware_recovery::MiddlewareRecoveryError` — enum; [source](../../lib/src/computation/v1/middleware_recovery.rs#L56).
- `drasi_lib::computation::v1::middleware_recovery::Recovered` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L150).
- `drasi_lib::computation::v1::middleware_recovery::RetainedOutput` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L144).
- `drasi_lib::computation::v1::middleware_recovery::TransformOperationError` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L176).
- `drasi_lib::computation::v1::middleware_recovery::TransformStore` — struct; [source](../../lib/src/computation/v1/middleware_recovery.rs#L161).
- `drasi_lib::computation::v1::ordered_heap::Head` — type alias; [source](../../lib/src/computation/v1/ordered_heap.rs#L81).
- `drasi_lib::computation::v1::ordered_heap::OrderedHeap` — struct; [source](../../lib/src/computation/v1/ordered_heap.rs#L88).
- `drasi_lib::computation::v1::ordered_heap::PriorityQueueEvent` — struct; [source](../../lib/src/computation/v1/ordered_heap.rs#L18).
- `drasi_lib::computation::v1::ordered_heap::QueueOrder` — trait; [source](../../lib/src/computation/v1/ordered_heap.rs#L10).
- `drasi_lib::computation::v1::ordered_heap::StreamKey` — enum; [source](../../lib/src/computation/v1/ordered_heap.rs#L75).
- `drasi_lib::computation::v1::output_bindings::OutputBindingError` — enum; [source](../../lib/src/computation/v1/output_bindings.rs#L85).
- `drasi_lib::computation::v1::output_bindings::OutputBindingState` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L327).
- `drasi_lib::computation::v1::output_bindings::OutputBindings` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L34).
- `drasi_lib::computation::v1::output_bindings::OutputDestination` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L21).
- `drasi_lib::computation::v1::output_bindings::OutputReservations` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L58).
- `drasi_lib::computation::v1::output_bindings::Record` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L107).
- `drasi_lib::computation::v1::output_bindings::SharedDestination` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L43).
- `drasi_lib::computation::v1::output_bindings::StandaloneOwner` — struct; [source](../../lib/src/computation/v1/output_bindings.rs#L337).
- `drasi_lib::computation::v1::output_bootstrap::Handover` — struct; [source](../../lib/src/computation/v1/output_bootstrap.rs#L26).
- `drasi_lib::computation::v1::output_bootstrap::OutputBootstrapProvider` — struct; [source](../../lib/src/computation/v1/output_bootstrap.rs#L40).
- `drasi_lib::computation::v1::output_bootstrap::OutputOwner` — struct; [source](../../lib/src/computation/v1/output_bootstrap.rs#L18).
- `drasi_lib::computation::v1::output_bootstrap::Prepared` — struct; [source](../../lib/src/computation/v1/output_bootstrap.rs#L33).
- `drasi_lib::computation::v1::output_catalogue::Baseline` — enum; [source](../../lib/src/computation/v1/output_catalogue.rs#L842).
- `drasi_lib::computation::v1::output_catalogue::CapturedView` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L848).
- `drasi_lib::computation::v1::output_catalogue::CurrentStateRead` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L881).
- `drasi_lib::computation::v1::output_catalogue::FencedOutputFollow` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L956).
- `drasi_lib::computation::v1::output_catalogue::OutputCatalogue` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L84).
- `drasi_lib::computation::v1::output_catalogue::OutputCatchUp` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L489).
- `drasi_lib::computation::v1::output_catalogue::OutputDescription` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L71).
- `drasi_lib::computation::v1::output_catalogue::OutputHandle` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L497).
- `drasi_lib::computation::v1::output_catalogue::ProviderAttachment` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L103).
- `drasi_lib::computation::v1::output_catalogue::Provision` — enum; [source](../../lib/src/computation/v1/output_catalogue.rs#L60).
- `drasi_lib::computation::v1::output_catalogue::ReadResult` — type alias; [source](../../lib/src/computation/v1/output_catalogue.rs#L40).
- `drasi_lib::computation::v1::output_catalogue::Resolved` — struct; [source](../../lib/src/computation/v1/output_catalogue.rs#L91).
- `drasi_lib::computation::v1::output_catalogue::projection::ProjectionRoute` — struct; [source](../../lib/src/computation/v1/output_catalogue/projection.rs#L14).
- `drasi_lib::computation::v1::output_catalogue::projection::Stage` — struct; [source](../../lib/src/computation/v1/output_catalogue/projection.rs#L7).
- `drasi_lib::computation::v1::pipe::AcceptanceState` — enum; [source](../../lib/src/computation/v1/pipe.rs#L73).
- `drasi_lib::computation::v1::pipe::Acknowledgement` — trait; [source](../../lib/src/computation/v1/pipe.rs#L116).
- `drasi_lib::computation::v1::pipe::BatchSendFailure` — struct; [source](../../lib/src/computation/v1/pipe.rs#L107).
- `drasi_lib::computation::v1::pipe::Delivery` — struct; [source](../../lib/src/computation/v1/pipe.rs#L129).
- `drasi_lib::computation::v1::pipe::EnqueueReceipt` — struct; [source](../../lib/src/computation/v1/pipe.rs#L24).
- `drasi_lib::computation::v1::pipe::EnvelopeReceiver` — trait; [source](../../lib/src/computation/v1/pipe.rs#L297).
- `drasi_lib::computation::v1::pipe::EnvelopeSender` — trait; [source](../../lib/src/computation/v1/pipe.rs#L186).
- `drasi_lib::computation::v1::pipe::HandlingOutcome` — enum; [source](../../lib/src/computation/v1/pipe.rs#L53).
- `drasi_lib::computation::v1::pipe::InputMergePolicy` — enum; [source](../../lib/src/computation/v1/pipe.rs#L79).
- `drasi_lib::computation::v1::pipe::Pipe` — trait; [source](../../lib/src/computation/v1/pipe.rs#L341).
- `drasi_lib::computation::v1::pipe::RetainedInput` — trait; [source](../../lib/src/computation/v1/pipe.rs#L239).
- `drasi_lib::computation::v1::pipe::RetainedInputs` — struct; [source](../../lib/src/computation/v1/pipe.rs#L254).
- `drasi_lib::computation::v1::pipe::SendFailure` — struct; [source](../../lib/src/computation/v1/pipe.rs#L62).
- `drasi_lib::computation::v1::pipe::batching::BatchBuffer` — struct; [source](../../lib/src/computation/v1/pipe/batching.rs#L10).
- `drasi_lib::computation::v1::pipe_metrics::PipeMetrics` — struct; [source](../../lib/src/computation/v1/pipe_metrics.rs#L29).
- `drasi_lib::computation::v1::pipe_metrics::PipeMetricsSnapshot` — struct; [source](../../lib/src/computation/v1/pipe_metrics.rs#L17).
- `drasi_lib::computation::v1::pipeline::ComputationPipelineBuilder` — struct; [source](../../lib/src/computation/v1/pipeline.rs#L134).
- `drasi_lib::computation::v1::pipeline::InstanceIndexProvider` — struct; [source](../../lib/src/computation/v1/pipeline.rs#L83).
- `drasi_lib::computation::v1::pipeline::MemoryQueryProvider` — struct; [source](../../lib/src/computation/v1/pipeline.rs#L32).
- `drasi_lib::computation::v1::producer_progress::GraphInputProgress` — struct; [source](../../lib/src/computation/v1/producer_progress.rs#L57).
- `drasi_lib::computation::v1::producer_progress::PositionedInput` — struct; [source](../../lib/src/computation/v1/producer_progress.rs#L71).
- `drasi_lib::computation::v1::producer_progress::ProducerBoundary` — enum; [source](../../lib/src/computation/v1/producer_progress.rs#L77).
- `drasi_lib::computation::v1::producer_progress::QueryInputOwner` — struct; [source](../../lib/src/computation/v1/producer_progress.rs#L34).
- `drasi_lib::computation::v1::qos_pipe::Ack` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1808).
- `drasi_lib::computation::v1::qos_pipe::BatchAck` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1860).
- `drasi_lib::computation::v1::qos_pipe::BatchCollection` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1843).
- `drasi_lib::computation::v1::qos_pipe::BatchLease` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1847).
- `drasi_lib::computation::v1::qos_pipe::Binding` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L408).
- `drasi_lib::computation::v1::qos_pipe::Bindings` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L402).
- `drasi_lib::computation::v1::qos_pipe::Cursor` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L206).
- `drasi_lib::computation::v1::qos_pipe::Endpoint` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1695).
- `drasi_lib::computation::v1::qos_pipe::Metadata` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L213).
- `drasi_lib::computation::v1::qos_pipe::Persistent` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L415).
- `drasi_lib::computation::v1::qos_pipe::QosChannel` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L451).
- `drasi_lib::computation::v1::qos_pipe::QosChannelDefinition` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L49).
- `drasi_lib::computation::v1::qos_pipe::QosChannelProgress` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L472).
- `drasi_lib::computation::v1::qos_pipe::QosJournalOptions` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L482).
- `drasi_lib::computation::v1::qos_pipe::QosPipe` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L2175).
- `drasi_lib::computation::v1::qos_pipe::QosPipeConfig` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L104).
- `drasi_lib::computation::v1::qos_pipe::Receiver` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1837).
- `drasi_lib::computation::v1::qos_pipe::RetainedCursor` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1891).
- `drasi_lib::computation::v1::qos_pipe::Sender` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1794).
- `drasi_lib::computation::v1::qos_pipe::State` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L227).
- `drasi_lib::computation::v1::qos_pipe::SubscriptionStart` — enum; [source](../../lib/src/computation/v1/qos_pipe.rs#L41).
- `drasi_lib::computation::v1::qos_pipe::WakeOnDrop` — struct; [source](../../lib/src/computation/v1/qos_pipe.rs#L1605).
- `drasi_lib::computation::v1::qos_pipe::admission::AdmissionOptions` — struct; [source](../../lib/src/computation/v1/qos_pipe/admission.rs#L15).
- `drasi_lib::computation::v1::qos_pipe::admission::AdmissionState` — struct; [source](../../lib/src/computation/v1/qos_pipe/admission.rs#L98).
- `drasi_lib::computation::v1::qos_pipe::admission::Producer` — struct; [source](../../lib/src/computation/v1/qos_pipe/admission.rs#L89).
- `drasi_lib::computation::v1::qos_pipe::admission::Receipt` — struct; [source](../../lib/src/computation/v1/qos_pipe/admission.rs#L82).
- `drasi_lib::computation::v1::qos_pipe::admission::WakeIfFenced` — struct; [source](../../lib/src/computation/v1/qos_pipe/admission.rs#L72).
- `drasi_lib::computation::v1::qos_pipe::ingress::ActivationFailure` — enum; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L92).
- `drasi_lib::computation::v1::qos_pipe::ingress::AdmissionActivation` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L772).
- `drasi_lib::computation::v1::qos_pipe::ingress::AdmissionLease` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L766).
- `drasi_lib::computation::v1::qos_pipe::ingress::Binding` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L82).
- `drasi_lib::computation::v1::qos_pipe::ingress::FeedbackAdmission` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L950).
- `drasi_lib::computation::v1::qos_pipe::ingress::QueuedRequest` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L12).
- `drasi_lib::computation::v1::qos_pipe::ingress::Reply` — type alias; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L10).
- `drasi_lib::computation::v1::qos_pipe::ingress::Request` — enum; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L17).
- `drasi_lib::computation::v1::qos_pipe::ingress::SourceAdmission` — struct; [source](../../lib/src/computation/v1/qos_pipe/ingress.rs#L65).
- `drasi_lib::computation::v1::qos_pipe::recovery::QosRecoveryOptions` — enum; [source](../../lib/src/computation/v1/qos_pipe/recovery.rs#L6).
- `drasi_lib::computation::v1::qos_pipe::replay::ReplayOptions` — struct; [source](../../lib/src/computation/v1/qos_pipe/replay.rs#L12).
- `drasi_lib::computation::v1::qos_pipe::replay::ReplayScan` — struct; [source](../../lib/src/computation/v1/qos_pipe/replay.rs#L48).
- `drasi_lib::computation::v1::qos_pipe::replay::ReplaySetup` — struct; [source](../../lib/src/computation/v1/qos_pipe/replay.rs#L258).
- `drasi_lib::computation::v1::qos_pipe::replay::ReplayState` — struct; [source](../../lib/src/computation/v1/qos_pipe/replay.rs#L36).
- `drasi_lib::computation::v1::qos_pipe::retirement::QosRetirement` — struct; [source](../../lib/src/computation/v1/qos_pipe/retirement.rs#L6).
- `drasi_lib::computation::v1::qos_pipe::shared::Action` — enum; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L150).
- `drasi_lib::computation::v1::qos_pipe::shared::QosReservation` — struct; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L111).
- `drasi_lib::computation::v1::qos_pipe::shared::Reply` — type alias; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L200).
- `drasi_lib::computation::v1::qos_pipe::shared::SharedChannel` — struct; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L17).
- `drasi_lib::computation::v1::qos_pipe::shared::SharedMutation` — struct; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L202).
- `drasi_lib::computation::v1::qos_pipe::shared::SubscriberWrite` — struct; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L171).
- `drasi_lib::computation::v1::qos_pipe::shared::Update` — struct; [source](../../lib/src/computation/v1/qos_pipe/shared.rs#L195).
- `drasi_lib::computation::v1::query::ContinuousQueryFactory` — struct; [source](../../lib/src/computation/v1/query.rs#L156).
- `drasi_lib::computation::v1::query::QueryIndexProviderResource` — struct; [source](../../lib/src/computation/v1/query.rs#L70).
- `drasi_lib::computation::v1::query_api::NativeQueryProgress` — struct; [source](../../lib/src/computation/v1/query_api.rs#L34).
- `drasi_lib::computation::v1::query_api::QueryApi` — struct; [source](../../lib/src/computation/v1/query_api.rs#L41).
- `drasi_lib::computation::v1::query_api::QueryApiOutput` — enum; [source](../../lib/src/computation/v1/query_api.rs#L24).
- `drasi_lib::computation::v1::query_bootstrap::BootstrapRetirement` — trait; [source](../../lib/src/computation/v1/query_bootstrap.rs#L120).
- `drasi_lib::computation::v1::query_bootstrap::ComputationBootstrapProvider` — trait; [source](../../lib/src/computation/v1/query_bootstrap.rs#L128).
- `drasi_lib::computation::v1::query_bootstrap::QueryBootstrapResource` — struct; [source](../../lib/src/computation/v1/query_bootstrap.rs#L245).
- `drasi_lib::computation::v1::query_catalog::CatalogInner` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L248).
- `drasi_lib::computation::v1::query_catalog::CatalogQuery` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L35).
- `drasi_lib::computation::v1::query_catalog::CatalogState` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L56).
- `drasi_lib::computation::v1::query_catalog::CatalogSubscription` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L147).
- `drasi_lib::computation::v1::query_catalog::ChannelLag` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L87).
- `drasi_lib::computation::v1::query_catalog::Delivered` — enum; [source](../../lib/src/computation/v1/query_catalog.rs#L142).
- `drasi_lib::computation::v1::query_catalog::DeliveryConfiguration` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L64).
- `drasi_lib::computation::v1::query_catalog::LocalQueryOutput` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L23).
- `drasi_lib::computation::v1::query_catalog::ObserverGate` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L116).
- `drasi_lib::computation::v1::query_catalog::QueryRegistration` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L260).
- `drasi_lib::computation::v1::query_catalog::QueryResultsCatalog` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L255).
- `drasi_lib::computation::v1::query_catalog::QueryResultsOutlet` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L595).
- `drasi_lib::computation::v1::query_catalog::QueryResultsOutletFactory` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L655).
- `drasi_lib::computation::v1::query_catalog::QuerySubscriptionHead` — struct; [source](../../lib/src/computation/v1/query_catalog.rs#L154).
- `drasi_lib::computation::v1::query_catalog::Subscriber` — enum; [source](../../lib/src/computation/v1/query_catalog.rs#L71).
- `drasi_lib::computation::v1::query_catalog::SubscriberReceiver` — enum; [source](../../lib/src/computation/v1/query_catalog.rs#L79).
- `drasi_lib::computation::v1::query_configuration::QueryDeclaration` — struct; [source](../../lib/src/computation/v1/query_configuration.rs#L13).
- `drasi_lib::computation::v1::query_configuration::QueryMiddlewareResource` — struct; [source](../../lib/src/computation/v1/query_configuration.rs#L11).
- `drasi_lib::computation::v1::query_construction::QueryAuthoring` — trait; [source](../../lib/src/computation/v1/query_construction.rs#L15).
- `drasi_lib::computation::v1::query_construction::QueryConstruction` — struct; [source](../../lib/src/computation/v1/query_construction.rs#L32).
- `drasi_lib::computation::v1::query_construction::QueryConstructor` — trait; [source](../../lib/src/computation/v1/query_construction.rs#L66).
- `drasi_lib::computation::v1::query_construction::QueryFactoryNotRegistered` — struct; [source](../../lib/src/computation/v1/query_construction.rs#L11).
- `drasi_lib::computation::v1::query_scheduling::QueryControlWakeup` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L171); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::computation::v1::query_scheduling::QueryScheduledSource` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L186).
- `drasi_lib::computation::v1::query_scheduling::QueryScheduledSourceFactory` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L351).
- `drasi_lib::computation::v1::query_scheduling::QuerySchedulingObservation` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L134).
- `drasi_lib::computation::v1::query_scheduling::QuerySchedulingResource` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L28).
- `drasi_lib::computation::v1::query_scheduling::QuerySchedulingSession` — struct; [source](../../lib/src/computation/v1/query_scheduling.rs#L127).
- `drasi_lib::computation::v1::ranked_pipe::Binding` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L42).
- `drasi_lib::computation::v1::ranked_pipe::Closure` — enum; [source](../../lib/src/computation/v1/ranked_pipe.rs#L35).
- `drasi_lib::computation::v1::ranked_pipe::Control` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L256).
- `drasi_lib::computation::v1::ranked_pipe::Entry` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L48).
- `drasi_lib::computation::v1::ranked_pipe::RankedInputPipeConfig` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L25).
- `drasi_lib::computation::v1::ranked_pipe::RankedInputQueue` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L74).
- `drasi_lib::computation::v1::ranked_pipe::RankedPipe` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L460).
- `drasi_lib::computation::v1::ranked_pipe::Receiver` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L411).
- `drasi_lib::computation::v1::ranked_pipe::Sender` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L291).
- `drasi_lib::computation::v1::ranked_pipe::State` — struct; [source](../../lib/src/computation/v1/ranked_pipe.rs#L65).
- `drasi_lib::computation::v1::recovery::ComponentRecovery` — struct; [source](../../lib/src/computation/v1/recovery.rs#L74).
- `drasi_lib::computation::v1::recovery::ProcessingRecovery` — enum; [source](../../lib/src/computation/v1/recovery.rs#L65).
- `drasi_lib::computation::v1::recovery::RecoveryGuarantee` — enum; [source](../../lib/src/computation/v1/recovery.rs#L41).
- `drasi_lib::computation::v1::recovery::RecoveryIncompatibility` — enum; [source](../../lib/src/computation/v1/recovery.rs#L278).
- `drasi_lib::computation::v1::recovery::RecoveryIssue` — struct; [source](../../lib/src/computation/v1/recovery.rs#L303).
- `drasi_lib::computation::v1::recovery::RecoveryParticipant` — enum; [source](../../lib/src/computation/v1/recovery.rs#L268).
- `drasi_lib::computation::v1::recovery::RecoveryPathReport` — struct; [source](../../lib/src/computation/v1/recovery.rs#L311).
- `drasi_lib::computation::v1::recovery::RecoveryRequirement` — struct; [source](../../lib/src/computation/v1/recovery.rs#L55).
- `drasi_lib::computation::v1::recovery::RecoveryScope` — enum; [source](../../lib/src/computation/v1/recovery.rs#L25).
- `drasi_lib::computation::v1::recovery::RecoveryValidationError` — struct; [source](../../lib/src/computation/v1/recovery.rs#L326).
- `drasi_lib::computation::v1::retained_pipe::Ack` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L296).
- `drasi_lib::computation::v1::retained_pipe::BatchAck` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L370).
- `drasi_lib::computation::v1::retained_pipe::BatchCollection` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L346).
- `drasi_lib::computation::v1::retained_pipe::BatchCursor` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L355).
- `drasi_lib::computation::v1::retained_pipe::BatchLease` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L351).
- `drasi_lib::computation::v1::retained_pipe::Receiver` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L340).
- `drasi_lib::computation::v1::retained_pipe::ReplayGapPolicy` — enum; [source](../../lib/src/computation/v1/retained_pipe.rs#L30).
- `drasi_lib::computation::v1::retained_pipe::RetainedPipe` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L619).
- `drasi_lib::computation::v1::retained_pipe::RetainedPipeConfig` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L46).
- `drasi_lib::computation::v1::retained_pipe::RetainedStoreResource` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L37).
- `drasi_lib::computation::v1::retained_pipe::SendAdmission` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L209).
- `drasi_lib::computation::v1::retained_pipe::Sender` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L226).
- `drasi_lib::computation::v1::retained_pipe::Shared` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L150).
- `drasi_lib::computation::v1::retained_pipe::State` — struct; [source](../../lib/src/computation/v1/retained_pipe.rs#L142).
- `drasi_lib::computation::v1::retained_store::IndexedEnvelopeStore` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L359).
- `drasi_lib::computation::v1::retained_store::IndexedJournalOptions` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L389).
- `drasi_lib::computation::v1::retained_store::IndexedState` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L379).
- `drasi_lib::computation::v1::retained_store::MemoryEnvelopeStore` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L113).
- `drasi_lib::computation::v1::retained_store::MemoryState` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L104).
- `drasi_lib::computation::v1::retained_store::RetainedEnvelopeStore` — trait; [source](../../lib/src/computation/v1/retained_store.rs#L48).
- `drasi_lib::computation::v1::retained_store::RetentionPolicy` — enum; [source](../../lib/src/computation/v1/retained_store.rs#L35).
- `drasi_lib::computation::v1::retained_store::StoredEnvelope` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L42).
- `drasi_lib::computation::v1::retained_store::WriteFence` — struct; [source](../../lib/src/computation/v1/retained_store.rs#L619).
- `drasi_lib::computation::v1::shared_storage::SharedStorageGroup` — struct; [source](../../lib/src/computation/v1/shared_storage.rs#L14).
- `drasi_lib::computation::v1::source_progress::CommittedProgressPublication` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L546).
- `drasi_lib::computation::v1::source_progress::CommittedPublicationOwner` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L556).
- `drasi_lib::computation::v1::source_progress::InputBoundary` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L135).
- `drasi_lib::computation::v1::source_progress::InputPositionBinding` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L129).
- `drasi_lib::computation::v1::source_progress::QuerySourceProgress` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L182).
- `drasi_lib::computation::v1::source_progress::QuerySourceProgressResource` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L542).
- `drasi_lib::computation::v1::source_progress::SourceProgressReader` — enum; [source](../../lib/src/computation/v1/source_progress.rs#L33).
- `drasi_lib::computation::v1::source_progress::VolatileWriter` — struct; [source](../../lib/src/computation/v1/source_progress.rs#L142).
- `drasi_lib::computation::v1::state_transfer::CurrentStateOptions` — struct; [source](../../lib/src/computation/v1/state_transfer.rs#L54).
- `drasi_lib::computation::v1::state_transfer::ReadResult` — type alias; [source](../../lib/src/computation/v1/state_transfer.rs#L23).
- `drasi_lib::computation::v1::state_transfer::Records` — type alias; [source](../../lib/src/computation/v1/state_transfer.rs#L61).
- `drasi_lib::computation::v1::state_transfer::SnapshotBatchLimits` — struct; [source](../../lib/src/computation/v1/state_transfer.rs#L25).
- `drasi_lib::computation::v1::state_transfer::SnapshotBatches` — struct; [source](../../lib/src/computation/v1/state_transfer.rs#L63).
- `drasi_lib::computation::v1::state_transfer::StateTransfer` — enum; [source](../../lib/src/computation/v1/state_transfer.rs#L42).
- `drasi_lib::computation::v1::state_transfer::file::DigestBytes` — type alias; [source](../../lib/src/computation/v1/state_transfer/file.rs#L20).
- `drasi_lib::computation::v1::state_transfer::file::FileTransfer` — struct; [source](../../lib/src/computation/v1/state_transfer/file.rs#L60).
- `drasi_lib::computation::v1::state_transfer::file::FileWriter` — struct; [source](../../lib/src/computation/v1/state_transfer/file.rs#L70).
- `drasi_lib::computation::v1::state_transfer::lane::Control` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L33).
- `drasi_lib::computation::v1::state_transfer::lane::Import` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L305).
- `drasi_lib::computation::v1::state_transfer::lane::Lane` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L394).
- `drasi_lib::computation::v1::state_transfer::lane::Packet` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L82).
- `drasi_lib::computation::v1::state_transfer::lane::Phase` — enum; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L76).
- `drasi_lib::computation::v1::state_transfer::lane::PipeResult` — type alias; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L24).
- `drasi_lib::computation::v1::state_transfer::lane::Receiver` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L311).
- `drasi_lib::computation::v1::state_transfer::lane::Sender` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L89).
- `drasi_lib::computation::v1::state_transfer::lane::Sending` — struct; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L70).
- `drasi_lib::computation::v1::state_transfer::lane::Status` — enum; [source](../../lib/src/computation/v1/state_transfer/lane.rs#L26).
- `drasi_lib::computation::v1::time_merge::Buffered` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L110).
- `drasi_lib::computation::v1::time_merge::Key` — type alias; [source](../../lib/src/computation/v1/time_merge.rs#L106).
- `drasi_lib::computation::v1::time_merge::LateEventPolicy` — enum; [source](../../lib/src/computation/v1/time_merge.rs#L31).
- `drasi_lib::computation::v1::time_merge::MergeWakeup` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L158).
- `drasi_lib::computation::v1::time_merge::MutationGuard` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L690).
- `drasi_lib::computation::v1::time_merge::Pending` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L127).
- `drasi_lib::computation::v1::time_merge::Schedule` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L152).
- `drasi_lib::computation::v1::time_merge::SourceState` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L117).
- `drasi_lib::computation::v1::time_merge::SourceTimeMergeDefinition` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L44).
- `drasi_lib::computation::v1::time_merge::SourceTimeMergeError` — enum; [source](../../lib/src/computation/v1/time_merge.rs#L69).
- `drasi_lib::computation::v1::time_merge::SourceTimeMergeSnapshot` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L91).
- `drasi_lib::computation::v1::time_merge::SourceTimeMergeTransformer` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L181).
- `drasi_lib::computation::v1::time_merge::State` — struct; [source](../../lib/src/computation/v1/time_merge.rs#L133).
- `drasi_lib::computation::v1::time_merge::factory::Recipe` — struct; [source](../../lib/src/computation/v1/time_merge/factory.rs#L8).
- `drasi_lib::computation::v1::time_merge::factory::SourceTimeMergeFactory` — struct; [source](../../lib/src/computation/v1/time_merge/factory.rs#L51).
- `drasi_lib::computation::v1::time_merge::recovery::Saved` — struct; [source](../../lib/src/computation/v1/time_merge/recovery.rs#L9).
- `drasi_lib::computation::v1::time_merge::storage::IndexConstruction` — type alias; [source](../../lib/src/computation/v1/time_merge/storage.rs#L8).
- `drasi_lib::computation::v1::time_merge::storage::SourceTimeMergeStorage` — struct; [source](../../lib/src/computation/v1/time_merge/storage.rs#L38).
- `drasi_lib::computation::v1::time_merge::storage::SourceTimeMergeStorageLease` — struct; [source](../../lib/src/computation/v1/time_merge/storage.rs#L30).
- `drasi_lib::computation::v1::time_merge::storage::StorageState` — struct; [source](../../lib/src/computation/v1/time_merge/storage.rs#L12).
- `drasi_lib::computation::v1::transaction_state::StepElements` — struct; [source](../../lib/src/computation/v1/transaction_state.rs#L238).
- `drasi_lib::computation::v1::transaction_state::TransactionContext` — struct; [source](../../lib/src/computation/v1/transaction_state.rs#L68).
- `drasi_lib::computation::v1::transaction_transformer::<local@1109>::Configuration` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L1109).
- `drasi_lib::computation::v1::transaction_transformer::LinearTransaction` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L367).
- `drasi_lib::computation::v1::transaction_transformer::Prepared` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L197).
- `drasi_lib::computation::v1::transaction_transformer::RunGuard` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L350).
- `drasi_lib::computation::v1::transaction_transformer::Step` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L189).
- `drasi_lib::computation::v1::transaction_transformer::TransactionStepDefinition` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L59).
- `drasi_lib::computation::v1::transaction_transformer::TransactionTransformer` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L779).
- `drasi_lib::computation::v1::transaction_transformer::TransactionTransformerDefinition` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L145).
- `drasi_lib::computation::v1::transaction_transformer::TransactionTransformerFactory` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L916).
- `drasi_lib::computation::v1::transaction_transformer::TransactionWakeup` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L319).
- `drasi_lib::computation::v1::transaction_transformer::TransactionalMiddlewareFactory` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L1095).
- `drasi_lib::computation::v1::transaction_transformer::TransactionalTransformer` — trait; [source](../../lib/src/computation/v1/transaction_transformer.rs#L36).
- `drasi_lib::computation::v1::transaction_transformer::TransactionalTransformerFactory` — trait; [source](../../lib/src/computation/v1/transaction_transformer.rs#L68).
- `drasi_lib::computation::v1::transaction_transformer::TransactionalTransformerRegistry` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L80).
- `drasi_lib::computation::v1::transaction_transformer::TransactionalTransformerRegistryResource` — struct; [source](../../lib/src/computation/v1/transaction_transformer.rs#L143).
- `drasi_lib::config::input::<local@147>::Input` — enum; [source](../../lib/src/config/input.rs#L147).
- `drasi_lib::config::input::ExpandedInput` — struct; [source](../../lib/src/config/input.rs#L98).
- `drasi_lib::config::input::QueryInputConfig` — struct; [source](../../lib/src/config/input.rs#L9).
- `drasi_lib::config::runtime::ComponentListEntry` — struct; [source](../../lib/src/config/runtime.rs#L24).
- `drasi_lib::config::runtime::QueryRuntime` — struct; [source](../../lib/src/config/runtime.rs#L85).
- `drasi_lib::config::runtime::ReactionRuntime` — struct; [source](../../lib/src/config/runtime.rs#L139).
- `drasi_lib::config::runtime::RuntimeConfig` — struct; [source](../../lib/src/config/runtime.rs#L209).
- `drasi_lib::config::runtime::SourceRuntime` — struct; [source](../../lib/src/config/runtime.rs#L32).
- `drasi_lib::config::schema::AssignedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L485).
- `drasi_lib::config::schema::DispatchMode` — enum; [source](../../lib/src/config/schema.rs#L28).
- `drasi_lib::config::schema::DrasiLibConfig` — struct; [source](../../lib/src/config/schema.rs#L154).
- `drasi_lib::config::schema::QueryConfig` — struct; [source](../../lib/src/config/schema.rs#L467).
- `drasi_lib::config::schema::QueryLanguage` — enum; [source](../../lib/src/config/schema.rs#L105).
- `drasi_lib::config::schema::QuerySettings` — struct; [source](../../lib/src/config/schema.rs#L501).
- `drasi_lib::config::schema::ResolvedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L512).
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
- `drasi_lib::error::Result` — type alias; [source](../../lib/src/error.rs#L385).
- `drasi_lib::error::RetainedError` — struct; [source](../../lib/src/error.rs#L391).
- `drasi_lib::indexes::config::StorageBackendRef` — enum; [source](../../lib/src/indexes/config.rs#L30).
- `drasi_lib::indexes::config::StorageBackendSpec` — enum; [source](../../lib/src/indexes/config.rs#L17).
- `drasi_lib::indexes::providers::IndexProviders` — struct; [source](../../lib/src/indexes/providers.rs#L31).
- `drasi_lib::indexes::providers::UnknownIndexProvider` — struct; [source](../../lib/src/indexes/providers.rs#L21).
- `drasi_lib::inspection::InspectionAPI` — struct; [source](../../lib/src/inspection.rs#L48).
- `drasi_lib::lib_core::DrasiLib` — struct; [source](../../lib/src/lib_core.rs#L57).
- `drasi_lib::lib_core::ShutdownCompletion` — enum; [source](../../lib/src/lib_core.rs#L30).
- `drasi_lib::lib_core::ShutdownOutcome` — struct; [source](../../lib/src/lib_core.rs#L43).
- `drasi_lib::management::<local@96>::Visitor` — struct; [source](../../lib/src/management/mod.rs#L96).
- `drasi_lib::management::ComponentDefinition` — struct; [source](../../lib/src/management/mod.rs#L36).
- `drasi_lib::management::ComponentRemoval` — struct; [source](../../lib/src/management/mod.rs#L335).
- `drasi_lib::management::DesiredInstance` — struct; [source](../../lib/src/management/mod.rs#L73).
- `drasi_lib::management::ManagementOptions` — struct; [source](../../lib/src/management/mod.rs#L296).
- `drasi_lib::management::ManagementResourceResolver` — trait; [source](../../lib/src/management/mod.rs#L199).
- `drasi_lib::management::ManagementStatus` — struct; [source](../../lib/src/management/mod.rs#L314).
- `drasi_lib::management::NoManagementResources` — struct; [source](../../lib/src/management/mod.rs#L280).
- `drasi_lib::management::UnsupportedDesiredInstanceVersion` — struct; [source](../../lib/src/management/mod.rs#L60).
- `drasi_lib::management::authoring::ConfigurationRequest` — struct; [source](../../lib/src/management/authoring.rs#L23).
- `drasi_lib::management::authoring::NewComponentDefinition` — enum; [source](../../lib/src/management/authoring.rs#L8).
- `drasi_lib::management::memory::MemoryConfigStore` — struct; [source](../../lib/src/management/memory.rs#L18).
- `drasi_lib::management::memory::Session` — struct; [source](../../lib/src/management/memory.rs#L33).
- `drasi_lib::management::memory::State` — struct; [source](../../lib/src/management/memory.rs#L24).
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
- `drasi_lib::managers::ReactionManager` — struct; [source](../../lib/src/managers.rs#L174).
- `drasi_lib::managers::SourceManager` — struct; [source](../../lib/src/managers.rs#L33).
- `drasi_lib::metrics::query_metrics::QueryOperationTimer` — struct; [source](../../lib/src/metrics/query_metrics.rs#L22).
- `drasi_lib::metrics::query_metrics::QueryOutputMetrics` — struct; [source](../../lib/src/metrics/query_metrics.rs#L56).
- `drasi_lib::metrics::query_metrics::QueryOutputMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L171).
- `drasi_lib::metrics::query_metrics::QueryProgressMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L37).
- `drasi_lib::observability::bootstrap::BootstrapTrace` — struct; [source](../../lib/src/observability/bootstrap.rs#L20).
- `drasi_lib::observability::bootstrap::CurrentGuard` — struct; [source](../../lib/src/observability/bootstrap.rs#L33).
- `drasi_lib::observability::bootstrap::SnapshotRead` — struct; [source](../../lib/src/observability/bootstrap.rs#L127).
- `drasi_lib::observability::bootstrap::State` — struct; [source](../../lib/src/observability/bootstrap.rs#L15).
- `drasi_lib::observability::component_log::ComponentLogBinding` — struct; [source](../../lib/src/observability/component_log.rs#L372).
- `drasi_lib::observability::component_log::ComponentLogChannel` — struct; [source](../../lib/src/observability/component_log.rs#L318).
- `drasi_lib::observability::component_log::ComponentLogKey` — struct; [source](../../lib/src/observability/component_log.rs#L172).
- `drasi_lib::observability::component_log::ComponentLogRegistry` — struct; [source](../../lib/src/observability/component_log.rs#L358).
- `drasi_lib::observability::component_log::ComponentLogType` — enum; [source](../../lib/src/observability/component_log.rs#L74).
- `drasi_lib::observability::component_log::LogLevel` — enum; [source](../../lib/src/observability/component_log.rs#L216).
- `drasi_lib::observability::component_log::LogMessage` — struct; [source](../../lib/src/observability/component_log.rs#L260).
- `drasi_lib::observability::component_log::LogMetadata` — struct; [source](../../lib/src/observability/component_log.rs#L246).
- `drasi_lib::observability::detail_metrics::CheckpointState` — struct; [source](../../lib/src/observability/detail_metrics.rs#L210).
- `drasi_lib::observability::detail_metrics::ProgressState` — struct; [source](../../lib/src/observability/detail_metrics.rs#L157).
- `drasi_lib::observability::detail_metrics::QueryEpoch` — struct; [source](../../lib/src/observability/detail_metrics.rs#L144).
- `drasi_lib::observability::detail_metrics::QueryHead` — struct; [source](../../lib/src/observability/detail_metrics.rs#L151).
- `drasi_lib::observability::detail_metrics::QueryMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L35).
- `drasi_lib::observability::detail_metrics::QueryPhase` — enum; [source](../../lib/src/observability/detail_metrics.rs#L11).
- `drasi_lib::observability::detail_metrics::QueryProgressObservations` — struct; [source](../../lib/src/observability/detail_metrics.rs#L163).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptionMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L218).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptions` — type alias; [source](../../lib/src/observability/detail_metrics.rs#L345).
- `drasi_lib::observability::event_history::ComponentEventChannel` — struct; [source](../../lib/src/observability/event_history.rs#L35).
- `drasi_lib::observability::event_history::ComponentEventHistory` — struct; [source](../../lib/src/observability/event_history.rs#L83).
- `drasi_lib::observability::handled_branch::HandledBranchObservation` — struct; [source](../../lib/src/observability/handled_branch.rs#L17).
- `drasi_lib::observability::log_runtime::Command` — enum; [source](../../lib/src/observability/log_runtime.rs#L137).
- `drasi_lib::observability::log_runtime::ComponentLogRuntime` — struct; [source](../../lib/src/observability/log_runtime.rs#L222).
- `drasi_lib::observability::log_runtime::FilterError` — type alias; [source](../../lib/src/observability/log_runtime.rs#L20).
- `drasi_lib::observability::log_runtime::LogCaptureLosses` — struct; [source](../../lib/src/observability/log_runtime.rs#L143).
- `drasi_lib::observability::log_runtime::LogPolicy` — struct; [source](../../lib/src/observability/log_runtime.rs#L56).
- `drasi_lib::observability::log_runtime::LoggingError` — enum; [source](../../lib/src/observability/log_runtime.rs#L25).
- `drasi_lib::observability::log_runtime::LoggingResult` — type alias; [source](../../lib/src/observability/log_runtime.rs#L54).
- `drasi_lib::observability::log_runtime::RuntimeInner` — struct; [source](../../lib/src/observability/log_runtime.rs#L149).
- `drasi_lib::observability::native_query::CausalContext` — struct; [source](../../lib/src/observability/native_query.rs#L32).
- `drasi_lib::observability::native_query::CurrentGuard` — struct; [source](../../lib/src/observability/native_query.rs#L106).
- `drasi_lib::observability::native_query::CurrentRootGuard` — struct; [source](../../lib/src/observability/native_query.rs#L98).
- `drasi_lib::observability::native_query::NativeQueryObserver` — struct; [source](../../lib/src/observability/native_query.rs#L180).
- `drasi_lib::observability::native_query::NativeQueryScope` — struct; [source](../../lib/src/observability/native_query.rs#L17).
- `drasi_lib::observability::native_query::QueryRoot` — struct; [source](../../lib/src/observability/native_query.rs#L37).
- `drasi_lib::observability::native_query::RuntimeQueryObservation` — struct; [source](../../lib/src/observability/native_query.rs#L256).
- `drasi_lib::observability::native_query::TransactionScope` — struct; [source](../../lib/src/observability/native_query.rs#L22).
- `drasi_lib::observability::native_query::UnarmedObservation` — struct; [source](../../lib/src/observability/native_query.rs#L184).
- `drasi_lib::observability::native_spans::<local@343>::Exit` — struct; [source](../../lib/src/observability/native_spans.rs#L343).
- `drasi_lib::observability::native_spans::<local@381>::Processing` — struct; [source](../../lib/src/observability/native_spans.rs#L381).
- `drasi_lib::observability::native_spans::NativeSpanCollector` — struct; [source](../../lib/src/observability/native_spans.rs#L123).
- `drasi_lib::observability::native_spans::NativeTelemetryError` — enum; [source](../../lib/src/observability/native_spans.rs#L19).
- `drasi_lib::observability::native_spans::Owner` — struct; [source](../../lib/src/observability/native_spans.rs#L105).
- `drasi_lib::observability::native_spans::Pending` — struct; [source](../../lib/src/observability/native_spans.rs#L75).
- `drasi_lib::observability::native_spans::Queue` — struct; [source](../../lib/src/observability/native_spans.rs#L39).
- `drasi_lib::observability::native_spans::Reservation` — struct; [source](../../lib/src/observability/native_spans.rs#L54).
- `drasi_lib::observability::native_spans::Result` — type alias; [source](../../lib/src/observability/native_spans.rs#L37).
- `drasi_lib::observability::native_spans::State` — struct; [source](../../lib/src/observability/native_spans.rs#L46).
- `drasi_lib::observability::operations::BindingState` — struct; [source](../../lib/src/observability/operations.rs#L262).
- `drasi_lib::observability::operations::ComponentObservations` — struct; [source](../../lib/src/observability/operations.rs#L244).
- `drasi_lib::observability::operations::CurrentGuard` — struct; [source](../../lib/src/observability/operations.rs#L271).
- `drasi_lib::observability::operations::ObservedOperation` — enum; [source](../../lib/src/observability/operations.rs#L20).
- `drasi_lib::observability::operations::OperationFields` — struct; [source](../../lib/src/observability/operations.rs#L220).
- `drasi_lib::observability::operations::OperationMetrics` — struct; [source](../../lib/src/observability/operations.rs#L237).
- `drasi_lib::observability::operations::OperationObservation` — struct; [source](../../lib/src/observability/operations.rs#L1066).
- `drasi_lib::observability::operations::QueryProcessingPhase` — enum; [source](../../lib/src/observability/operations.rs#L51).
- `drasi_lib::observability::plugin_telemetry::RuntimePluginTelemetry` — struct; [source](../../lib/src/observability/plugin_telemetry.rs#L79).
- `drasi_lib::observability::queues::QueueBinding` — struct; [source](../../lib/src/observability/queues.rs#L34).
- `drasi_lib::observability::queues::QueueObservations` — struct; [source](../../lib/src/observability/queues.rs#L8).
- `drasi_lib::observability::queues::State` — struct; [source](../../lib/src/observability/queues.rs#L15).
- `drasi_lib::observability::telemetry::ComponentNames` — struct; [source](../../lib/src/observability/telemetry.rs#L174).
- `drasi_lib::observability::telemetry::GraphTelemetry` — struct; [source](../../lib/src/observability/telemetry.rs#L155).
- `drasi_lib::observability::telemetry::RuntimeObservability` — struct; [source](../../lib/src/observability/telemetry.rs#L23).
- `drasi_lib::observability::telemetry::TelemetryOptions` — struct; [source](../../lib/src/observability/telemetry.rs#L29).
- `drasi_lib::observability::tracing_layer::ComponentInfo` — struct; [source](../../lib/src/observability/tracing_layer.rs#L215).
- `drasi_lib::observability::tracing_layer::ComponentInfoVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L241).
- `drasi_lib::observability::tracing_layer::ComponentLogFilter` — struct; [source](../../lib/src/observability/tracing_layer.rs#L79).
- `drasi_lib::observability::tracing_layer::ComponentLogLayer` — struct; [source](../../lib/src/observability/tracing_layer.rs#L62).
- `drasi_lib::observability::tracing_layer::ComponentSpanContext` — enum; [source](../../lib/src/observability/tracing_layer.rs#L223).
- `drasi_lib::observability::tracing_layer::MessageVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L302).
- `drasi_lib::observability::worker::InputProgress` — struct; [source](../../lib/src/observability/worker.rs#L243).
- `drasi_lib::observability::worker::ReactionInput` — struct; [source](../../lib/src/observability/worker.rs#L250).
- `drasi_lib::observability::worker::ReactionWork` — struct; [source](../../lib/src/observability/worker.rs#L189).
- `drasi_lib::observability::worker::WorkerObservation` — struct; [source](../../lib/src/observability/worker.rs#L174).
- `drasi_lib::observability::worker::WorkerTelemetry` — struct; [source](../../lib/src/observability/worker.rs#L17).
- `drasi_lib::queries::label_extractor::DefaultQueryConfig` — struct; [source](../../lib/src/queries/label_extractor.rs#L29).
- `drasi_lib::queries::label_extractor::LabelExtractor` — struct; [source](../../lib/src/queries/label_extractor.rs#L47).
- `drasi_lib::queries::label_extractor::QueryLabels` — struct; [source](../../lib/src/queries/label_extractor.rs#L136).
- `drasi_lib::queries::manager::QueryManager` — struct; [source](../../lib/src/queries/manager.rs#L31).
- `drasi_lib::queries::traits::Query` — trait; [source](../../lib/src/queries/traits.rs#L26).
- `drasi_lib::query_results::ChangeMessage` — struct; [source](../../lib/src/query_results.rs#L31).
- `drasi_lib::query_results::ChangeReceiver` — trait; [source](../../lib/src/query_results.rs#L51).
- `drasi_lib::query_results::FetchError` — enum; [source](../../lib/src/query_results.rs#L114).
- `drasi_lib::query_results::KeyedSnapshotRow` — struct; [source](../../lib/src/query_results.rs#L76).
- `drasi_lib::query_results::OutboxGap` — struct; [source](../../lib/src/query_results.rs#L100).
- `drasi_lib::query_results::OutboxResponse` — struct; [source](../../lib/src/query_results.rs#L210).
- `drasi_lib::query_results::OutboxStream` — struct; [source](../../lib/src/query_results.rs#L349).
- `drasi_lib::query_results::QueryResultSubscription` — struct; [source](../../lib/src/query_results.rs#L148).
- `drasi_lib::query_results::QuerySubscriptionResponse` — struct; [source](../../lib/src/query_results.rs#L66).
- `drasi_lib::query_results::SnapshotResponse` — struct; [source](../../lib/src/query_results.rs#L132).
- `drasi_lib::query_results::SnapshotStream` — struct; [source](../../lib/src/query_results.rs#L234).
- `drasi_lib::recovery::RecoveryPolicy` — enum; [source](../../lib/src/recovery.rs#L23).
- `drasi_lib::state_guard::StateGuard` — struct; [source](../../lib/src/state_guard.rs#L24).
- `drasi_lib::test_support::ControlInner` — struct; [source](../../lib/src/test_support.rs#L58); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::ControlState` — struct; [source](../../lib/src/test_support.rs#L68); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::DrainReport` — struct; [source](../../lib/src/test_support.rs#L29); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::FailureObserver` — struct; [source](../../lib/src/test_support.rs#L272); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::PendingRequest` — struct; [source](../../lib/src/test_support.rs#L267); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestControl` — struct; [source](../../lib/src/test_support.rs#L48); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestSession` — struct; [source](../../lib/src/test_support.rs#L321); conditional: `cfg (feature = "test-support")`.
- `drasi_query_common::configuration::QueryExecutionSettingsExt` — trait; [source](../../components/query-common/src/configuration.rs#L42).
- `drasi_query_common::configuration::QueryInputScopes` — type alias; [source](../../components/query-common/src/configuration.rs#L125).
- `drasi_query_common::definition::ContinuousQueryDefinition` — struct; [source](../../components/query-common/src/definition.rs#L23).
- `drasi_query_common::execution::PreparedQueryInput` — struct; [source](../../components/query-common/src/execution.rs#L20).
- `drasi_query_common::execution::QueryOperation` — struct; [source](../../components/query-common/src/execution.rs#L62).
- `drasi_query_common::publication::QueryPublicationCheckpoint` — enum; [source](../../components/query-common/src/publication.rs#L12).
- `drasi_query_common::publication::QueryResetMarker` — struct; [source](../../components/query-common/src/publication.rs#L49).
- `drasi_query_common::query_output::QueryOutputProvider` — struct; [source](../../components/query-common/src/query_output.rs#L31).
- `drasi_query_common::query_output::ReadResult` — type alias; [source](../../components/query-common/src/query_output.rs#L26).
- `drasi_query_common::query_state::QueryOutputHead` — struct; [source](../../components/query-common/src/query_state.rs#L441).
- `drasi_query_common::query_state::QueryOutputOwner` — struct; [source](../../components/query-common/src/query_state.rs#L277).
- `drasi_query_common::query_state::QueryOutputState` — struct; [source](../../components/query-common/src/query_state.rs#L33).
- `drasi_query_common::query_state::QueryPublicationGuard` — struct; [source](../../components/query-common/src/query_state.rs#L579).
- `drasi_query_common::query_state::QueryResults` — struct; [source](../../components/query-common/src/query_state.rs#L264).

## Namespace LOC inventory

The interactive companion colors these same **exclusive** namespace totals. Child namespaces are not double-counted.

| Namespace | Code lines | Named types |
|---|---:|---:|
| `drasi_computation_contracts` | 104 | 0 |
| `drasi_computation_contracts::admission_messages` | 79 | 5 |
| `drasi_computation_contracts::binary_codec` | 626 | 15 |
| `drasi_computation_contracts::bootstrap` | 84 | 6 |
| `drasi_computation_contracts::bootstrap_session` | 474 | 9 |
| `drasi_computation_contracts::codec` | 477 | 13 |
| `drasi_computation_contracts::component_data` | 134 | 6 |
| `drasi_computation_contracts::component_reference` | 37 | 1 |
| `drasi_computation_contracts::component_state` | 75 | 3 |
| `drasi_computation_contracts::component_update` | 21 | 3 |
| `drasi_computation_contracts::configuration_constraint` | 277 | 2 |
| `drasi_computation_contracts::consumer_progress` | 85 | 4 |
| `drasi_computation_contracts::data` | 491 | 20 |
| `drasi_computation_contracts::delivery` | 436 | 9 |
| `drasi_computation_contracts::delivery_failure` | 92 | 3 |
| `drasi_computation_contracts::description` | 684 | 25 |
| `drasi_computation_contracts::element_image` | 175 | 2 |
| `drasi_computation_contracts::element_patch` | 159 | 3 |
| `drasi_computation_contracts::envelope` | 370 | 10 |
| `drasi_computation_contracts::error` | 140 | 3 |
| `drasi_computation_contracts::exchange` | 220 | 7 |
| `drasi_computation_contracts::graph_codec` | 686 | 7 |
| `drasi_computation_contracts::graph_codec::result_change` | 115 | 1 |
| `drasi_computation_contracts::graph_codec::result_node` | 203 | 4 |
| `drasi_computation_contracts::graph_view` | 677 | 12 |
| `drasi_computation_contracts::identity` | 89 | 4 |
| `drasi_computation_contracts::input_position` | 36 | 2 |
| `drasi_computation_contracts::internal` | 2 | 0 |
| `drasi_computation_contracts::internal::change` | 81 | 3 |
| `drasi_computation_contracts::internal::change::computation_bridge` | 27 | 0 |
| `drasi_computation_contracts::internal::typed_change` | 627 | 22 |
| `drasi_computation_contracts::internal::typed_change::adapters` | 677 | 2 |
| `drasi_computation_contracts::internal::typed_change::canonical` | 623 | 3 |
| `drasi_computation_contracts::lifecycle` | 279 | 11 |
| `drasi_computation_contracts::output_follow` | 308 | 10 |
| `drasi_computation_contracts::output_identity` | 254 | 3 |
| `drasi_computation_contracts::output_read` | 572 | 16 |
| `drasi_computation_contracts::pause` | 209 | 4 |
| `drasi_computation_contracts::port_formats` | 210 | 4 |
| `drasi_computation_contracts::ports` | 352 | 9 |
| `drasi_computation_contracts::primary_ports` | 81 | 1 |
| `drasi_computation_contracts::producer_identity` | 225 | 2 |
| `drasi_computation_contracts::progress` | 100 | 5 |
| `drasi_computation_contracts::query_codec` | 853 | 11 |
| `drasi_computation_contracts::query_configuration` | 143 | 5 |
| `drasi_computation_contracts::query_identity` | 182 | 3 |
| `drasi_computation_contracts::query_joins` | 52 | 2 |
| `drasi_computation_contracts::query_read` | 126 | 4 |
| `drasi_computation_contracts::query_recovery` | 100 | 8 |
| `drasi_computation_contracts::reconnect` | 76 | 2 |
| `drasi_computation_contracts::scheduling` | 181 | 9 |
| `drasi_computation_contracts::snapshot` | 8 | 1 |
| `drasi_computation_contracts::snapshot_consumer` | 6 | 1 |
| `drasi_computation_contracts::source_failure` | 33 | 1 |
| `drasi_computation_contracts::source_schema` | 6 | 1 |
| `drasi_computation_contracts::source_transaction` | 719 | 16 |
| `drasi_computation_contracts::source_transaction::hex` | 30 | 0 |
| `drasi_computation_contracts::telemetry` | 448 | 11 |
| `drasi_computation_contracts::telemetry::catalogue` | 190 | 5 |
| `drasi_computation_contracts::telemetry::execution` | 265 | 4 |
| `drasi_computation_contracts::telemetry::execution_scope` | 275 | 6 |
| `drasi_computation_contracts::telemetry::facade` | 154 | 4 |
| `drasi_computation_contracts::telemetry::handled_branch` | 485 | 15 |
| `drasi_computation_contracts::telemetry::lifetime` | 207 | 8 |
| `drasi_computation_contracts::telemetry::otel` | 167 | 3 |
| `drasi_computation_contracts::telemetry::otel_completed` | 243 | 2 |
| `drasi_computation_contracts::telemetry::plugin` | 150 | 4 |
| `drasi_computation_contracts::telemetry::query` | 108 | 7 |
| `drasi_computation_contracts::telemetry::records` | 526 | 21 |
| `drasi_computation_contracts::telemetry::registration` | 334 | 7 |
| `drasi_computation_contracts::telemetry::scoped_metrics` | 390 | 12 |
| `drasi_computation_contracts::workers` | 294 | 6 |
| `drasi_core` | 12 | 0 |
| `drasi_core::computation` | 61 | 3 |
| `drasi_core::computation::group_outbox` | 90 | 1 |
| `drasi_core::computation::indexes` | 226 | 5 |
| `drasi_core::computation::io_scope` | 190 | 6 |
| `drasi_core::computation::observation` | 46 | 3 |
| `drasi_core::computation::operation` | 369 | 4 |
| `drasi_core::computation::query_adapter` | 454 | 3 |
| `drasi_core::computation::scoped_index` | 312 | 1 |
| `drasi_core::computation::scoped_index::output` | 302 | 0 |
| `drasi_core::computation::transaction` | 45 | 2 |
| `drasi_core::computation::transaction_group` | 495 | 10 |
| `drasi_core::evaluation` | 14 | 0 |
| `drasi_core::evaluation::context` | 157 | 3 |
| `drasi_core::evaluation::expressions` | 2197 | 2 |
| `drasi_core::evaluation::functions` | 130 | 6 |
| `drasi_core::evaluation::functions::aggregation` | 47 | 2 |
| `drasi_core::evaluation::functions::aggregation::avg` | 246 | 1 |
| `drasi_core::evaluation::functions::aggregation::collect` | 108 | 1 |
| `drasi_core::evaluation::functions::aggregation::count` | 107 | 1 |
| `drasi_core::evaluation::functions::aggregation::last` | 106 | 1 |
| `drasi_core::evaluation::functions::aggregation::lazy_sorted_set` | 102 | 3 |
| `drasi_core::evaluation::functions::aggregation::linear_gradient` | 233 | 1 |
| `drasi_core::evaluation::functions::aggregation::max` | 527 | 1 |
| `drasi_core::evaluation::functions::aggregation::min` | 517 | 1 |
| `drasi_core::evaluation::functions::aggregation::sum` | 271 | 1 |
| `drasi_core::evaluation::functions::context_mutators` | 21 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar` | 22 | 0 |
| `drasi_core::evaluation::functions::cypher_scalar::char_length` | 31 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::coalesce` | 23 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::head` | 36 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::is_empty` | 33 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::last` | 36 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::null_if` | 28 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::size` | 32 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::timestamp` | 40 | 1 |
| `drasi_core::evaluation::functions::cypher_scalar::to_boolean` | 87 | 2 |
| `drasi_core::evaluation::functions::cypher_scalar::to_float` | 96 | 2 |
| `drasi_core::evaluation::functions::cypher_scalar::to_integer` | 110 | 2 |
| `drasi_core::evaluation::functions::drasi` | 6 | 0 |
| `drasi_core::evaluation::functions::drasi::max` | 53 | 1 |
| `drasi_core::evaluation::functions::drasi::min` | 53 | 1 |
| `drasi_core::evaluation::functions::drasi::stdevp` | 69 | 1 |
| `drasi_core::evaluation::functions::future` | 88 | 1 |
| `drasi_core::evaluation::functions::future::awaiting` | 23 | 1 |
| `drasi_core::evaluation::functions::future::future_element` | 107 | 1 |
| `drasi_core::evaluation::functions::future::previous_distinct_value` | 130 | 1 |
| `drasi_core::evaluation::functions::future::previous_value` | 128 | 1 |
| `drasi_core::evaluation::functions::future::sliding_window` | 194 | 1 |
| `drasi_core::evaluation::functions::future::state_codec` | 348 | 2 |
| `drasi_core::evaluation::functions::future::true_for` | 236 | 1 |
| `drasi_core::evaluation::functions::future::true_later` | 101 | 1 |
| `drasi_core::evaluation::functions::future::true_now_or_later` | 104 | 1 |
| `drasi_core::evaluation::functions::future::true_until` | 131 | 1 |
| `drasi_core::evaluation::functions::list` | 12 | 0 |
| `drasi_core::evaluation::functions::list::distinct` | 41 | 1 |
| `drasi_core::evaluation::functions::list::index_of` | 38 | 1 |
| `drasi_core::evaluation::functions::list::insert` | 54 | 1 |
| `drasi_core::evaluation::functions::list::range` | 117 | 1 |
| `drasi_core::evaluation::functions::list::reduce` | 94 | 1 |
| `drasi_core::evaluation::functions::list::tail` | 36 | 1 |
| `drasi_core::evaluation::functions::metadata` | 67 | 2 |
| `drasi_core::evaluation::functions::numeric` | 12 | 0 |
| `drasi_core::evaluation::functions::numeric::abs` | 59 | 1 |
| `drasi_core::evaluation::functions::numeric::ceil` | 69 | 1 |
| `drasi_core::evaluation::functions::numeric::floor` | 71 | 1 |
| `drasi_core::evaluation::functions::numeric::numeric_round` | 737 | 1 |
| `drasi_core::evaluation::functions::numeric::random` | 35 | 1 |
| `drasi_core::evaluation::functions::numeric::sign` | 73 | 1 |
| `drasi_core::evaluation::functions::past` | 228 | 3 |
| `drasi_core::evaluation::functions::temporal_duration` | 6 | 0 |
| `drasi_core::evaluation::functions::temporal_duration::temporal_duration` | 1090 | 5 |
| `drasi_core::evaluation::functions::temporal_instant` | 10 | 0 |
| `drasi_core::evaluation::functions::temporal_instant::temporal_instant` | 2178 | 9 |
| `drasi_core::evaluation::functions::text` | 1 | 0 |
| `drasi_core::evaluation::functions::text::text` | 628 | 14 |
| `drasi_core::evaluation::functions::trigonometric` | 12 | 0 |
| `drasi_core::evaluation::functions::trigonometric::cos` | 71 | 1 |
| `drasi_core::evaluation::functions::trigonometric::degrees` | 71 | 1 |
| `drasi_core::evaluation::functions::trigonometric::pi` | 25 | 1 |
| `drasi_core::evaluation::functions::trigonometric::radians` | 71 | 1 |
| `drasi_core::evaluation::functions::trigonometric::sin` | 71 | 1 |
| `drasi_core::evaluation::functions::trigonometric::tan` | 71 | 1 |
| `drasi_core::evaluation::instant_query_clock` | 28 | 1 |
| `drasi_core::evaluation::parts` | 757 | 1 |
| `drasi_core::evaluation::temporal_constants` | 1 | 0 |
| `drasi_core::evaluation::variable_value` | 1 | 0 |
| `drasi_core::hashing` | 16 | 0 |
| `drasi_core::hashing::spooky` | 436 | 1 |
| `drasi_core::in_memory_index` | 6 | 0 |
| `drasi_core::in_memory_index::in_memory_checkpoint_store` | 145 | 2 |
| `drasi_core::in_memory_index::in_memory_element_index` | 641 | 2 |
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
| `drasi_core::path_solver` | 440 | 4 |
| `drasi_core::path_solver::match_path` | 1 | 0 |
| `drasi_core::path_solver::solution` | 153 | 2 |
| `drasi_core::query` | 12 | 0 |
| `drasi_core::query::auto_future_queue_consumer` | 65 | 1 |
| `drasi_core::query::continuous_query` | 210 | 2 |
| `drasi_core::query::evaluator` | 906 | 5 |
| `drasi_core::query::query_builder` | 235 | 1 |
| `drasi_core::query::transaction_projection` | 178 | 2 |
| `drasi_core_types` | 12 | 0 |
| `drasi_core_types::component_identity` | 180 | 4 |
| `drasi_core_types::data_value` | 471 | 5 |
| `drasi_core_types::evaluation` | 171 | 4 |
| `drasi_core_types::evaluation::context` | 3 | 0 |
| `drasi_core_types::evaluation::temporal_constants` | 30 | 0 |
| `drasi_core_types::evaluation::variable_value` | 460 | 3 |
| `drasi_core_types::evaluation::variable_value::de` | 19 | 0 |
| `drasi_core_types::evaluation::variable_value::duration` | 61 | 1 |
| `drasi_core_types::evaluation::variable_value::float` | 186 | 2 |
| `drasi_core_types::evaluation::variable_value::from` | 168 | 0 |
| `drasi_core_types::evaluation::variable_value::index` | 109 | 2 |
| `drasi_core_types::evaluation::variable_value::index::private` | 7 | 1 |
| `drasi_core_types::evaluation::variable_value::integer` | 225 | 3 |
| `drasi_core_types::evaluation::variable_value::partial_eq` | 313 | 0 |
| `drasi_core_types::evaluation::variable_value::ser` | 60 | 0 |
| `drasi_core_types::evaluation::variable_value::zoned_datetime` | 115 | 1 |
| `drasi_core_types::evaluation::variable_value::zoned_time` | 43 | 1 |
| `drasi_core_types::interface` | 87 | 1 |
| `drasi_core_types::interface::checkpoint` | 14 | 1 |
| `drasi_core_types::interface::checkpoint_store` | 58 | 1 |
| `drasi_core_types::interface::durability` | 85 | 4 |
| `drasi_core_types::interface::element_index` | 79 | 6 |
| `drasi_core_types::interface::future_queue` | 36 | 3 |
| `drasi_core_types::interface::future_reference` | 9 | 1 |
| `drasi_core_types::interface::index_set` | 20 | 1 |
| `drasi_core_types::interface::live_results_writer` | 30 | 2 |
| `drasi_core_types::interface::middleware_error` | 23 | 2 |
| `drasi_core_types::interface::outbox_writer` | 77 | 2 |
| `drasi_core_types::interface::result_index` | 189 | 9 |
| `drasi_core_types::interface::session_control` | 49 | 3 |
| `drasi_core_types::interface::source_middleware` | 19 | 2 |
| `drasi_core_types::models` | 119 | 8 |
| `drasi_core_types::models::change_ordering` | 7 | 1 |
| `drasi_core_types::models::element` | 190 | 4 |
| `drasi_core_types::models::element_value` | 390 | 3 |
| `drasi_core_types::models::element_value::float_image` | 42 | 2 |
| `drasi_core_types::models::source_change` | 100 | 2 |
| `drasi_core_types::models::timestamp_range` | 39 | 2 |
| `drasi_core_types::profiling` | 243 | 6 |
| `drasi_core_types::query` | 78 | 2 |
| `drasi_core_types::query::match_path` | 237 | 3 |
| `drasi_core_types::schema` | 181 | 8 |
| `drasi_core_types::storage_identity` | 226 | 4 |
| `drasi_lib` | 64 | 0 |
| `drasi_lib::application` | 10 | 0 |
| `drasi_lib::application::bootstrap` | 155 | 2 |
| `drasi_lib::application::handle` | 98 | 1 |
| `drasi_lib::application::property_builder` | 46 | 1 |
| `drasi_lib::application::reaction` | 264 | 5 |
| `drasi_lib::application::source` | 209 | 3 |
| `drasi_lib::builder` | 511 | 2 |
| `drasi_lib::channels` | 5 | 0 |
| `drasi_lib::channels::events` | 6 | 0 |
| `drasi_lib::component_events` | 34 | 7 |
| `drasi_lib::component_graph` | 6 | 0 |
| `drasi_lib::component_graph::graph` | 116 | 1 |
| `drasi_lib::component_graph::node` | 83 | 5 |
| `drasi_lib::component_graph::wait` | 42 | 0 |
| `drasi_lib::component_ops` | 77 | 0 |
| `drasi_lib::computation` | 7 | 0 |
| `drasi_lib::computation::components` | 217 | 3 |
| `drasi_lib::computation::creation` | 92 | 1 |
| `drasi_lib::computation::instance` | 972 | 13 |
| `drasi_lib::computation::instance_ops` | 422 | 1 |
| `drasi_lib::computation::internal` | 1 | 0 |
| `drasi_lib::computation::runtime` | 1008 | 2 |
| `drasi_lib::computation::runtime::configuration` | 354 | 0 |
| `drasi_lib::computation::runtime::events` | 232 | 2 |
| `drasi_lib::computation::runtime::inspection` | 873 | 0 |
| `drasi_lib::computation::runtime::managed` | 368 | 2 |
| `drasi_lib::computation::runtime::native_query` | 1241 | 4 |
| `drasi_lib::computation::runtime::query_assembly` | 888 | 0 |
| `drasi_lib::computation::runtime::snapshot` | 108 | 0 |
| `drasi_lib::computation::v1` | 153 | 0 |
| `drasi_lib::computation::v1::binary_codec` | 1 | 0 |
| `drasi_lib::computation::v1::bootstrap_ports` | 365 | 11 |
| `drasi_lib::computation::v1::bootstrap_window` | 255 | 6 |
| `drasi_lib::computation::v1::bounded_pipe` | 468 | 15 |
| `drasi_lib::computation::v1::broadcast_pipe` | 219 | 7 |
| `drasi_lib::computation::v1::codec` | 1 | 0 |
| `drasi_lib::computation::v1::component` | 170 | 10 |
| `drasi_lib::computation::v1::component_state` | 233 | 3 |
| `drasi_lib::computation::v1::composite_bootstrap` | 809 | 13 |
| `drasi_lib::computation::v1::consumer_progress` | 131 | 2 |
| `drasi_lib::computation::v1::consumer_recovery` | 1371 | 15 |
| `drasi_lib::computation::v1::control` | 749 | 13 |
| `drasi_lib::computation::v1::data` | 1 | 0 |
| `drasi_lib::computation::v1::delivery` | 594 | 11 |
| `drasi_lib::computation::v1::delivery::retirement` | 116 | 4 |
| `drasi_lib::computation::v1::entities` | 516 | 14 |
| `drasi_lib::computation::v1::envelope` | 1 | 0 |
| `drasi_lib::computation::v1::error` | 1 | 0 |
| `drasi_lib::computation::v1::factories` | 31 | 0 |
| `drasi_lib::computation::v1::feedback` | 168 | 3 |
| `drasi_lib::computation::v1::graph` | 3662 | 22 |
| `drasi_lib::computation::v1::graph::addition` | 1141 | 4 |
| `drasi_lib::computation::v1::graph::configuration` | 99 | 2 |
| `drasi_lib::computation::v1::graph::consumer_progress` | 238 | 1 |
| `drasi_lib::computation::v1::graph::controller` | 8569 | 30 |
| `drasi_lib::computation::v1::graph::controller::reconcile` | 4381 | 5 |
| `drasi_lib::computation::v1::graph::execution` | 374 | 6 |
| `drasi_lib::computation::v1::graph::identity` | 232 | 1 |
| `drasi_lib::computation::v1::graph::input_progress` | 263 | 4 |
| `drasi_lib::computation::v1::graph::recovery` | 520 | 1 |
| `drasi_lib::computation::v1::graph::registry` | 337 | 2 |
| `drasi_lib::computation::v1::graph::resource_tasks` | 615 | 6 |
| `drasi_lib::computation::v1::graph::resources` | 465 | 0 |
| `drasi_lib::computation::v1::graph::retirement` | 173 | 2 |
| `drasi_lib::computation::v1::graph::sink_batching` | 677 | 4 |
| `drasi_lib::computation::v1::graph::sink_delivery` | 196 | 3 |
| `drasi_lib::computation::v1::graph::specification` | 1224 | 28 |
| `drasi_lib::computation::v1::graph::state_lane` | 267 | 2 |
| `drasi_lib::computation::v1::graph::topology` | 906 | 8 |
| `drasi_lib::computation::v1::graph_bootstrap` | 1996 | 21 |
| `drasi_lib::computation::v1::graph_codec` | 4 | 0 |
| `drasi_lib::computation::v1::hooks` | 222 | 7 |
| `drasi_lib::computation::v1::inspection` | 732 | 8 |
| `drasi_lib::computation::v1::inventory` | 139 | 6 |
| `drasi_lib::computation::v1::journal_budget` | 66 | 2 |
| `drasi_lib::computation::v1::lifecycle` | 855 | 44 |
| `drasi_lib::computation::v1::middleware` | 943 | 5 |
| `drasi_lib::computation::v1::middleware_recovery` | 930 | 9 |
| `drasi_lib::computation::v1::ordered_heap` | 169 | 5 |
| `drasi_lib::computation::v1::output_bindings` | 400 | 8 |
| `drasi_lib::computation::v1::output_bootstrap` | 273 | 4 |
| `drasi_lib::computation::v1::output_catalogue` | 900 | 12 |
| `drasi_lib::computation::v1::output_catalogue::projection` | 187 | 2 |
| `drasi_lib::computation::v1::output_identity` | 2 | 0 |
| `drasi_lib::computation::v1::pipe` | 242 | 13 |
| `drasi_lib::computation::v1::pipe::batching` | 80 | 1 |
| `drasi_lib::computation::v1::pipe_metrics` | 54 | 2 |
| `drasi_lib::computation::v1::pipeline` | 866 | 3 |
| `drasi_lib::computation::v1::ports` | 1 | 0 |
| `drasi_lib::computation::v1::producer_progress` | 511 | 4 |
| `drasi_lib::computation::v1::qos_pipe` | 2077 | 22 |
| `drasi_lib::computation::v1::qos_pipe::admission` | 553 | 5 |
| `drasi_lib::computation::v1::qos_pipe::ingress` | 860 | 9 |
| `drasi_lib::computation::v1::qos_pipe::recovery` | 92 | 1 |
| `drasi_lib::computation::v1::qos_pipe::replay` | 227 | 4 |
| `drasi_lib::computation::v1::qos_pipe::retirement` | 60 | 1 |
| `drasi_lib::computation::v1::qos_pipe::shared` | 653 | 7 |
| `drasi_lib::computation::v1::qos_pipe::state` | 71 | 0 |
| `drasi_lib::computation::v1::query` | 585 | 2 |
| `drasi_lib::computation::v1::query_api` | 730 | 3 |
| `drasi_lib::computation::v1::query_bootstrap` | 101 | 3 |
| `drasi_lib::computation::v1::query_catalog` | 722 | 16 |
| `drasi_lib::computation::v1::query_codec` | 1 | 0 |
| `drasi_lib::computation::v1::query_configuration` | 111 | 2 |
| `drasi_lib::computation::v1::query_construction` | 185 | 4 |
| `drasi_lib::computation::v1::query_identity` | 1 | 0 |
| `drasi_lib::computation::v1::query_scheduling` | 429 | 6 |
| `drasi_lib::computation::v1::ranked_pipe` | 438 | 10 |
| `drasi_lib::computation::v1::recovery` | 257 | 10 |
| `drasi_lib::computation::v1::retained_pipe` | 620 | 14 |
| `drasi_lib::computation::v1::retained_store` | 915 | 9 |
| `drasi_lib::computation::v1::shared_storage` | 105 | 1 |
| `drasi_lib::computation::v1::source_progress` | 760 | 8 |
| `drasi_lib::computation::v1::source_transaction` | 1 | 0 |
| `drasi_lib::computation::v1::state_transfer` | 206 | 6 |
| `drasi_lib::computation::v1::state_transfer::file` | 216 | 3 |
| `drasi_lib::computation::v1::state_transfer::lane` | 408 | 10 |
| `drasi_lib::computation::v1::time_merge` | 957 | 13 |
| `drasi_lib::computation::v1::time_merge::factory` | 262 | 2 |
| `drasi_lib::computation::v1::time_merge::recovery` | 390 | 1 |
| `drasi_lib::computation::v1::time_merge::storage` | 148 | 4 |
| `drasi_lib::computation::v1::transaction_state` | 304 | 2 |
| `drasi_lib::computation::v1::transaction_transformer` | 1026 | 15 |
| `drasi_lib::config` | 13 | 0 |
| `drasi_lib::config::input` | 141 | 3 |
| `drasi_lib::config::runtime` | 150 | 5 |
| `drasi_lib::config::schema` | 417 | 7 |
| `drasi_lib::config::snapshot` | 47 | 5 |
| `drasi_lib::error` | 200 | 7 |
| `drasi_lib::indexes` | 5 | 0 |
| `drasi_lib::indexes::config` | 16 | 2 |
| `drasi_lib::indexes::providers` | 86 | 2 |
| `drasi_lib::inspection` | 542 | 1 |
| `drasi_lib::lib_core` | 591 | 3 |
| `drasi_lib::lib_core_ops` | 5 | 0 |
| `drasi_lib::lib_core_ops::graph_ops` | 68 | 0 |
| `drasi_lib::lib_core_ops::metrics_ops` | 38 | 0 |
| `drasi_lib::lib_core_ops::query_ops` | 250 | 0 |
| `drasi_lib::lib_core_ops::reaction_ops` | 131 | 0 |
| `drasi_lib::lib_core_ops::source_ops` | 135 | 0 |
| `drasi_lib::management` | 434 | 9 |
| `drasi_lib::management::authoring` | 29 | 2 |
| `drasi_lib::management::declarations` | 64 | 0 |
| `drasi_lib::management::memory` | 225 | 3 |
| `drasi_lib::management::queries` | 127 | 2 |
| `drasi_lib::management::runtime` | 1983 | 8 |
| `drasi_lib::management::runtime::prepare` | 741 | 0 |
| `drasi_lib::management::runtime::update_planning` | 648 | 0 |
| `drasi_lib::management::store` | 136 | 10 |
| `drasi_lib::management::transitions` | 521 | 3 |
| `drasi_lib::management::updates` | 94 | 3 |
| `drasi_lib::managers` | 233 | 2 |
| `drasi_lib::metrics` | 4 | 0 |
| `drasi_lib::metrics::query_metrics` | 127 | 4 |
| `drasi_lib::observability` | 29 | 0 |
| `drasi_lib::observability::bootstrap` | 111 | 4 |
| `drasi_lib::observability::component_log` | 343 | 8 |
| `drasi_lib::observability::detail_metrics` | 250 | 9 |
| `drasi_lib::observability::event_history` | 139 | 2 |
| `drasi_lib::observability::handled_branch` | 222 | 1 |
| `drasi_lib::observability::log_runtime` | 491 | 8 |
| `drasi_lib::observability::logging` | 11 | 0 |
| `drasi_lib::observability::native_query` | 409 | 9 |
| `drasi_lib::observability::native_spans` | 381 | 10 |
| `drasi_lib::observability::operations` | 1195 | 8 |
| `drasi_lib::observability::plugin_telemetry` | 293 | 1 |
| `drasi_lib::observability::queues` | 168 | 3 |
| `drasi_lib::observability::telemetry` | 455 | 4 |
| `drasi_lib::observability::tracing_layer` | 249 | 6 |
| `drasi_lib::observability::worker` | 248 | 5 |
| `drasi_lib::profiling` | 1 | 0 |
| `drasi_lib::queries` | 11 | 0 |
| `drasi_lib::queries::label_extractor` | 95 | 3 |
| `drasi_lib::queries::manager` | 206 | 1 |
| `drasi_lib::queries::traits` | 33 | 1 |
| `drasi_lib::query_results` | 235 | 11 |
| `drasi_lib::recovery` | 8 | 1 |
| `drasi_lib::schema` | 1 | 0 |
| `drasi_lib::state_guard` | 33 | 1 |
| `drasi_lib::test_support` | 298 | 7 |
| `drasi_lib::workers` | 1 | 0 |
| `drasi_query_common` | 33 | 0 |
| `drasi_query_common::configuration` | 160 | 2 |
| `drasi_query_common::definition` | 104 | 1 |
| `drasi_query_common::execution` | 190 | 2 |
| `drasi_query_common::publication` | 59 | 2 |
| `drasi_query_common::query_output` | 189 | 2 |
| `drasi_query_common::query_state` | 529 | 5 |
| `drasi_query_common::recovery` | 165 | 0 |
| `drasi_query_common::scheduling` | 1 | 0 |

## Extraction limitations requiring review

**22 explicit diagnostics.** These are also searchable in the companion and retained in the JSON. An unresolved or erased target is never silently matched by its short name. The field declaration remains available even when no concrete matrix edge can be inferred.

- `drasi_computation_contracts::internal::change::ProcessingContextNode field contribution: generic/associated target T is not a concrete runtime type`
- `drasi_computation_contracts::telemetry::execution_scope::ScopedExecution field future: generic/associated target F is not a concrete runtime type`
- `drasi_computation_contracts::telemetry::otel::TelemetrySampler field 0: generic/associated target S is not a concrete runtime type`
- `drasi_computation_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor field sampler: generic/associated target S is not a concrete runtime type`
- `drasi_computation_contracts::telemetry::otel_completed::Shared field processor: generic/associated target P is not a concrete runtime type`
- `drasi_computation_contracts::workers::Observed field future: generic/associated target F is not a concrete runtime type`
- `drasi_computation_contracts::workers::WorkerCompletion field 0: generic/associated target T is not a concrete runtime type`
- `drasi_core::computation::indexes::ComputationResource field resource: generic/associated target T is not a concrete runtime type`
- `drasi_core::computation::scoped_index::ScopedIndex field inner: generic/associated target T is not a concrete runtime type`
- `drasi_core::hashing::spooky::SpookyHasher field m_data: symbolic array extent SC_BUF_SIZE`
- `drasi_core::hashing::spooky::SpookyHasher field m_state: symbolic array extent SC_NUM_VARS`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target K is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target V is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field order: generic/associated target K is not a concrete runtime type`
- `drasi_core_types::models::timestamp_range::TimestampBound field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::computation::v1::bounded_pipe::Receiver field receiver: generic/associated target T is not a concrete runtime type`
- `drasi_lib::computation::v1::bounded_pipe::Sender field budget: generic/associated target T :: Budget is not a concrete runtime type`
- `drasi_lib::computation::v1::bounded_pipe::Sender field sender: generic/associated target T is not a concrete runtime type`
- `drasi_lib::computation::v1::graph::specification::SharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::computation::v1::graph::specification::WeakSharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::computation::v1::ordered_heap::PriorityQueueEvent field event: generic/associated target T is not a concrete runtime type`
- `drasi_lib::query_results::ChangeMessage field payload: generic/associated target T is not a concrete runtime type`
