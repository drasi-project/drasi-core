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
- The [maintainers guide](computation-graph-maintainers-guide.md) and
  [managed configuration](../../docs/reference/managed-configuration.md).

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
  lib -->|"1 shared"| runtime["Runtime<br/>DrasiLib API integration + services<br/>RuntimeFactory; Events<br/>cleanup_candidates, NOT membership registry"]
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
  root -->|"query-specific members"| helpers["Subscription readers; scheduled input<br/>generation-fenced lifecycle groups"]
  runtime -.->|"assembles; does not execute"| query
  runtime -.->|"assembles and controls"| helpers
  root -->|"immutable declaration resource"| declaration["QueryDeclaration<br/>identity, selected providers, defaults and typed preparation failure<br/>no driver or query execution"]
  query -->|"optional compatibility metadata"| declaration
  root -->|"0..* other components"| native["Source / ContinuousModel / Reaction / Service<br/>same root controller and owned node tasks"]
```

**Read the two slot/lease edges as an exclusive transfer, not two copies.**
`GraphSlot` temporarily contains `None` while its driver's `GraphLease` owns the
graph. The analogous pattern exists for component instances in the next diagram.
Stopping processing is not equivalent to disposing graph ownership.

Source anchors:
[DrasiLib](../src/lib_core.rs),
[instance owner and leases](../src/graph/instance.rs),
[Runtime initialization](../src/graph/runtime.rs),
[configuration owner](../src/graph/runtime/configuration.rs),
[query assembly](../src/graph/runtime/query_assembly.rs),
[query plugin component](../../components/continuous-models/query/src/indexed.rs),
[Host query construction](../../components/host-sdk/src/plugins/factory/query.rs),
[query configuration shell](../src/graph/query.rs),
[query API adapter](../src/graph/runtime/graph_query.rs),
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
  component -->|"Continuous model or Continuous Query"| transform["Box dyn ContinuousModel"]
  component -->|"Reaction"| reaction["Box dyn Reaction"]
  component -->|"Service"| service["Box dyn ComputationService"]
  component -->|"Deferred / Unresolved"| deferred["descriptor / factory recipe<br/>not an active implementation yet"]
  instance -->|"0..* per input/output binding"| endpoints["Incoming / Outgoing<br/>pipe endpoints + PipeGuard"]
  ops -->|"1 per running data operation"| budget["NodeWorkBudget - run-local<br/>yield after 64 work checkpoints"]
  provider -.->|"connects typed ports"| endpoints
  endpoints -->|"transport payloads"| envelope["ChangeEnvelope<br/>shared ChangeEvent + branch context"]
  transform -.->|"emits then delivery_completed<br/>continuations before input ack"| endpoints
  source -.->|"emits"| endpoints
  endpoints -.->|"delivers"| reaction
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
[graph fields and GraphRun](../src/graph/engine.rs),
[controller slots, leases and Operations](../src/graph/engine/controller.rs),
[resource contracts](../src/graph/engine/specification.rs),
[registry](../src/graph/engine/registry.rs),
[inspection](../src/graph/inspection.rs),
[QoS transports](../src/graph/pipe/qos.rs).

### Query execution detail

The query component and its evaluator are **not the same object**.
The one root graph owns the source subscription readers, ranked input,
selected query component, scheduled-work input and supporting resources.
Results leave the graph only through reactions connected to the query. There is no nested query graph or transaction-container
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
  query -->|"0..* pending/replayed envelopes"| reactions["Root-hosted reactions"]
```

Ordering is over available inputs, not a global watermark over unseen events.
The transaction owns persisted processing state; delivery confirmation is a
separate step. Committed replay preserves logical identity without reevaluation.
Standalone `ContinuousQuery` shares the evaluator implementation; it is not
another evaluator algorithm hidden inside ComputationGraph.

The query's canonical rows, retained output and read/recovery helpers live in
`drasi-query-common`; there is no Host result mirror. Non-query scheduled
processing uses the same contracts-level committed wakeup policy and its
existing Host transaction, not another scheduler runtime. The Continuous
View runs on the shared stateful continuous model runtime: its inputs and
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
| One root per DrasiLib | another root-owning field, collection of application graphs, new root construction path | `InstanceGraph::initialize` rejects repeat initialization; [instance tests](../src/graph/instance.rs). Add a runtime instance-identity assertion spanning all additions. |
| Queries do not create private runtimes | a query adapter gains an evaluator, private graph or driver | [Query assembly](../src/graph/runtime/query_assembly.rs), [query component](../src/graph/query.rs) and [runtime lifecycle tests](../src/graph/runtime/tests/lifecycle.rs). Assert one inventory scope and preserve sibling generations, resources and output during replacement. |
| No shadow registry | manager/view gains owned membership/topology or mutation state | [ComponentGraphView](../src/component_graph/graph.rs). Inspect new incoming/outgoing edges to Runtime and graph snapshots. |
| One query algorithm | graph implements matching/projection/aggregation separately | [QueryEvaluator](../../core/src/query/evaluator.rs); [query adapter](../../core/src/graph/query_adapter.rs). Require adapter changes to preserve evaluator reuse. |
| Cleanup retains ownership | erased task/resource owner or removal of awaited cleanup | Instance/graph leases, rejected additions, resource cleanup maps. Add failure/cancellation-path evidence alongside each new owner. |
| Observation does not pin retired owners | weak registry/view edge becomes strong | [registry](../src/graph/engine/registry.rs) and [inspection](../src/graph/inspection.rs). Diff relationship modes, not only endpoint names. |
| Public names are not extra implementations | re-export counted as a second type or obsolete façade becomes runtime owner | Definition-site inventory and existing compatibility-path tests. |
| Configuration is not reconstructibility | new opaque provider/component passed off as persistable recipe | [managed configuration](../../docs/reference/managed-configuration.md). Review factory/resource recipes separately from runtime fields. |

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

Generated from **573 source files**; **1873 named types**. Source fingerprint: `fnv1a64:5978861bbc8aeb8b`.

Names below are definition-site paths, not duplicate public re-export paths. Block-local declarations use an explicit `<local@line>` lexical identifier because Rust provides no importable path for them. Traits and aliases are included, but are not extra runtime objects.

- `drasi_contracts::bootstrap::BootstrapCompletion` — struct; [source](../../components/contracts/src/bootstrap.rs#L43).
- `drasi_contracts::bootstrap::BootstrapPreparation` — enum; [source](../../components/contracts/src/bootstrap.rs#L157).
- `drasi_contracts::bootstrap::BootstrapSnapshot` — struct; [source](../../components/contracts/src/bootstrap.rs#L149).
- `drasi_contracts::bootstrap::BootstrapState` — trait; [source](../../components/contracts/src/bootstrap.rs#L52).
- `drasi_contracts::bootstrap::BootstrapStatus` — struct; [source](../../components/contracts/src/bootstrap.rs#L31).
- `drasi_contracts::bootstrap::BootstrapWatermark` — struct; [source](../../components/contracts/src/bootstrap.rs#L77).
- `drasi_contracts::bootstrap::session::BootstrapLabels` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L277).
- `drasi_contracts::bootstrap::session::BootstrapMarker` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L469).
- `drasi_contracts::bootstrap::session::BootstrapReplayError` — enum; [source](../../components/contracts/src/bootstrap/session.rs#L399).
- `drasi_contracts::bootstrap::session::BootstrapRequest` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L95).
- `drasi_contracts::bootstrap::session::BootstrapSessionEvent` — enum; [source](../../components/contracts/src/bootstrap/session.rs#L360).
- `drasi_contracts::bootstrap::session::BootstrapSessionId` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L61).
- `drasi_contracts::bootstrap::session::CatchUpFailure` — enum; [source](../../components/contracts/src/bootstrap/session.rs#L212).
- `drasi_contracts::bootstrap::session::Completion` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L478).
- `drasi_contracts::bootstrap::session::Failure` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L493).
- `drasi_contracts::bootstrap::session::SessionState` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L486).
- `drasi_contracts::bootstrap::session::SourceCatchUp` — struct; [source](../../components/contracts/src/bootstrap/session.rs#L156).
- `drasi_contracts::bootstrap::snapshot_reader::SnapshotReader` — trait; [source](../../components/contracts/src/bootstrap/snapshot_reader.rs#L10).
- `drasi_contracts::component::capability::Capability` — enum; [source](../../components/contracts/src/component/capability.rs#L52).
- `drasi_contracts::component::capability::CapabilityDefect` — enum; [source](../../components/contracts/src/component/capability.rs#L612).
- `drasi_contracts::component::capability::Claim` — struct; [source](../../components/contracts/src/component/capability.rs#L295).
- `drasi_contracts::component::capability::ClaimList` — enum; [source](../../components/contracts/src/component/capability.rs#L582).
- `drasi_contracts::component::capability::Dimension` — enum; [source](../../components/contracts/src/component/capability.rs#L111).
- `drasi_contracts::component::capability::IdentityGrade` — enum; [source](../../components/contracts/src/component/capability.rs#L32).
- `drasi_contracts::component::capability::InstanceClaims` — struct; [source](../../components/contracts/src/component/capability.rs#L449).
- `drasi_contracts::component::capability::KindCapabilities` — struct; [source](../../components/contracts/src/component/capability.rs#L802).
- `drasi_contracts::component::capability::KindSites` — struct; [source](../../components/contracts/src/component/capability.rs#L664).
- `drasi_contracts::component::capability::Site` — enum; [source](../../components/contracts/src/component/capability.rs#L244).
- `drasi_contracts::component::compatibility::<local@340>::Mark` — enum; [source](../../components/contracts/src/component/compatibility.rs#L340).
- `drasi_contracts::component::compatibility::Rule` — enum; [source](../../components/contracts/src/component/compatibility.rs#L22).
- `drasi_contracts::component::compatibility::Wait` — enum; [source](../../components/contracts/src/component/compatibility.rs#L290).
- `drasi_contracts::component::compatibility::WaitEdge` — struct; [source](../../components/contracts/src/component/compatibility.rs#L317).
- `drasi_contracts::component::configuration_constraint::ConfigurationConstraint` — struct; [source](../../components/contracts/src/component/configuration_constraint.rs#L12).
- `drasi_contracts::component::configuration_constraint::ConfigurationPosition` — struct; [source](../../components/contracts/src/component/configuration_constraint.rs#L279).
- `drasi_contracts::component::configuration_refusal::ConfigurationRefusal` — struct; [source](../../components/contracts/src/component/configuration_refusal.rs#L11).
- `drasi_contracts::component::configuration_refusal::RefusesSetting` — trait; [source](../../components/contracts/src/component/configuration_refusal.rs#L84).
- `drasi_contracts::component::configuration_value::ConfigurationValue` — enum; [source](../../components/contracts/src/component/configuration_value.rs#L8).
- `drasi_contracts::component::description::BootstrapAcceptance` — enum; [source](../../components/contracts/src/component/description.rs#L184).
- `drasi_contracts::component::description::BootstrapCompletionKind` — enum; [source](../../components/contracts/src/component/description.rs#L93).
- `drasi_contracts::component::description::BootstrapCoordination` — struct; [source](../../components/contracts/src/component/description.rs#L247).
- `drasi_contracts::component::description::BootstrapInputDescription` — struct; [source](../../components/contracts/src/component/description.rs#L211).
- `drasi_contracts::component::description::BootstrapOutputDescription` — struct; [source](../../components/contracts/src/component/description.rs#L141).
- `drasi_contracts::component::description::BootstrapProtocol` — struct; [source](../../components/contracts/src/component/description.rs#L64).
- `drasi_contracts::component::description::BoundClaims` — type alias; [source](../../components/contracts/src/component/description.rs#L263).
- `drasi_contracts::component::description::ComponentDescription` — struct; [source](../../components/contracts/src/component/description.rs#L268).
- `drasi_contracts::component::description::DescriptionError` — enum; [source](../../components/contracts/src/component/description.rs#L703).
- `drasi_contracts::component::description::ElementIdentity` — struct; [source](../../components/contracts/src/component/description.rs#L128).
- `drasi_contracts::component::description::ElementNamespace` — enum; [source](../../components/contracts/src/component/description.rs#L114).
- `drasi_contracts::component::description::Incompatibility` — enum; [source](../../components/contracts/src/component/description.rs#L754).
- `drasi_contracts::component::description::InstanceDeclaration` — struct; [source](../../components/contracts/src/component/description.rs#L515).
- `drasi_contracts::component::description::OutputRelation` — struct; [source](../../components/contracts/src/component/description.rs#L25).
- `drasi_contracts::component::description::PortDescription` — enum; [source](../../components/contracts/src/component/description.rs#L52).
- `drasi_contracts::component::description::ServedNamespace` — enum; [source](../../components/contracts/src/component/description.rs#L921).
- `drasi_contracts::component::failure_kind::ClassifiedError` — struct; [source](../../components/contracts/src/component/failure_kind.rs#L68).
- `drasi_contracts::component::failure_kind::FailureKind` — enum; [source](../../components/contracts/src/component/failure_kind.rs#L16).
- `drasi_contracts::component::fingerprint::ChangeClass` — enum; [source](../../components/contracts/src/component/fingerprint.rs#L24).
- `drasi_contracts::component::fingerprint::Fingerprint` — struct; [source](../../components/contracts/src/component/fingerprint.rs#L61).
- `drasi_contracts::component::fingerprint::FingerprintChange` — enum; [source](../../components/contracts/src/component/fingerprint.rs#L214).
- `drasi_contracts::component::fingerprint::Fingerprints` — struct; [source](../../components/contracts/src/component/fingerprint.rs#L158).
- `drasi_contracts::component::identity::ComponentRole` — enum; [source](../../components/contracts/src/component/identity.rs#L85).
- `drasi_contracts::component::identity::ImplementationIdentity` — struct; [source](../../components/contracts/src/component/identity.rs#L17).
- `drasi_contracts::component::identity::PluginIdentity` — struct; [source](../../components/contracts/src/component/identity.rs#L7).
- `drasi_contracts::component::kind::Kind` — struct; [source](../../components/contracts/src/component/kind.rs#L385).
- `drasi_contracts::component::kind::KindError` — enum; [source](../../components/contracts/src/component/kind.rs#L287).
- `drasi_contracts::component::kind::ResourceRole` — enum; [source](../../components/contracts/src/component/kind.rs#L207).
- `drasi_contracts::component::kind::Role` — enum; [source](../../components/contracts/src/component/kind.rs#L35).
- `drasi_contracts::component::kind::RoleGroup` — enum; [source](../../components/contracts/src/component/kind.rs#L26).
- `drasi_contracts::component::lifecycle::ApplyError` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L431).
- `drasi_contracts::component::lifecycle::Assessment` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L358).
- `drasi_contracts::component::lifecycle::DisposeReason` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L29).
- `drasi_contracts::component::lifecycle::Interrupted` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L172).
- `drasi_contracts::component::lifecycle::LifecycleError` — struct; [source](../../components/contracts/src/component/lifecycle.rs#L71).
- `drasi_contracts::component::lifecycle::LifecycleResult` — type alias; [source](../../components/contracts/src/component/lifecycle.rs#L82).
- `drasi_contracts::component::lifecycle::OperationScope` — struct; [source](../../components/contracts/src/component/lifecycle.rs#L249).
- `drasi_contracts::component::lifecycle::StateIntent` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L46).
- `drasi_contracts::component::lifecycle::StopMode` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L17).
- `drasi_contracts::component::lifecycle::UpdateBoundary` — enum; [source](../../components/contracts/src/component/lifecycle.rs#L326).
- `drasi_contracts::component::owned_state::OwnedStateEntry` — struct; [source](../../components/contracts/src/component/owned_state.rs#L12).
- `drasi_contracts::component::owned_state::OwnedStateQuery` — struct; [source](../../components/contracts/src/component/owned_state.rs#L24).
- `drasi_contracts::component::reference::ComponentReference` — enum; [source](../../components/contracts/src/component/reference.rs#L10).
- `drasi_contracts::component::state::ComponentStateError` — enum; [source](../../components/contracts/src/component/state.rs#L66).
- `drasi_contracts::component::state::StateMutation` — enum; [source](../../components/contracts/src/component/state.rs#L21).
- `drasi_contracts::component::state::StateValue` — struct; [source](../../components/contracts/src/component/state.rs#L61).
- `drasi_contracts::component::update::ComponentUpdateData` — enum; [source](../../components/contracts/src/component/update.rs#L22).
- `drasi_contracts::component::update::ComponentUpdateMode` — enum; [source](../../components/contracts/src/component/update.rs#L9).
- `drasi_contracts::component::update::ComponentUpdatePlan` — struct; [source](../../components/contracts/src/component/update.rs#L36).
- `drasi_contracts::configuration_change::AcceptedPlan` — struct; [source](../../components/contracts/src/configuration_change.rs#L155).
- `drasi_contracts::configuration_change::AuthoredField` — enum; [source](../../components/contracts/src/configuration_change.rs#L445).
- `drasi_contracts::configuration_change::ChangeDirective` — enum; [source](../../components/contracts/src/configuration_change.rs#L807).
- `drasi_contracts::configuration_change::ChangeRecord` — enum; [source](../../components/contracts/src/configuration_change.rs#L190).
- `drasi_contracts::configuration_change::ComponentBindings` — struct; [source](../../components/contracts/src/configuration_change.rs#L529).
- `drasi_contracts::configuration_change::ComponentRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L306).
- `drasi_contracts::configuration_change::ConfigurationChange` — struct; [source](../../components/contracts/src/configuration_change.rs#L47).
- `drasi_contracts::configuration_change::ConfigurationOperation` — enum; [source](../../components/contracts/src/configuration_change.rs#L77).
- `drasi_contracts::configuration_change::ConnectionKey` — struct; [source](../../components/contracts/src/configuration_change.rs#L255).
- `drasi_contracts::configuration_change::ConnectionRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L625).
- `drasi_contracts::configuration_change::ConnectionSetting` — enum; [source](../../components/contracts/src/configuration_change.rs#L487).
- `drasi_contracts::configuration_change::Directive` — enum; [source](../../components/contracts/src/configuration_change.rs#L793).
- `drasi_contracts::configuration_change::GeneratedFor` — struct; [source](../../components/contracts/src/configuration_change.rs#L591).
- `drasi_contracts::configuration_change::GraphRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L285).
- `drasi_contracts::configuration_change::IdentityBinding` — enum; [source](../../components/contracts/src/configuration_change.rs#L580).
- `drasi_contracts::configuration_change::InputField` — enum; [source](../../components/contracts/src/configuration_change.rs#L469).
- `drasi_contracts::configuration_change::InstanceRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L275).
- `drasi_contracts::configuration_change::ProviderDeclaration` — struct; [source](../../components/contracts/src/configuration_change.rs#L761).
- `drasi_contracts::configuration_change::RecordKey` — enum; [source](../../components/contracts/src/configuration_change.rs#L222).
- `drasi_contracts::configuration_change::ReferenceSite` — struct; [source](../../components/contracts/src/configuration_change.rs#L604).
- `drasi_contracts::configuration_change::ResourceOrigin` — enum; [source](../../components/contracts/src/configuration_change.rs#L717).
- `drasi_contracts::configuration_change::ResourceRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L673).
- `drasi_contracts::configuration_change::ResourceSpecificationRecord` — struct; [source](../../components/contracts/src/configuration_change.rs#L704).
- `drasi_contracts::configuration_change::SnapshotsBinding` — struct; [source](../../components/contracts/src/configuration_change.rs#L562).
- `drasi_contracts::configuration_change::StoredFingerprints` — struct; [source](../../components/contracts/src/configuration_change.rs#L426); conditional: `cfg (feature = "schema")`.
- `drasi_contracts::configuration_change::publication::Changes` — struct; [source](../../components/contracts/src/configuration_change/publication.rs#L145).
- `drasi_contracts::configuration_change::publication::Publication` — struct; [source](../../components/contracts/src/configuration_change/publication.rs#L54).
- `drasi_contracts::data::ChangeOperation` — enum; [source](../../components/contracts/src/data.rs#L452).
- `drasi_contracts::data::ChangeSet` — struct; [source](../../components/contracts/src/data.rs#L493).
- `drasi_contracts::data::ChangeSetId` — struct; [source](../../components/contracts/src/data.rs#L141).
- `drasi_contracts::data::ChangeSetRef` — type alias; [source](../../components/contracts/src/data.rs#L490).
- `drasi_contracts::data::EnvelopeId` — struct; [source](../../components/contracts/src/data.rs#L145).
- `drasi_contracts::data::PortId` — struct; [source](../../components/contracts/src/data.rs#L88).
- `drasi_contracts::data::Record` — struct; [source](../../components/contracts/src/data.rs#L387).
- `drasi_contracts::data::RecordId` — struct; [source](../../components/contracts/src/data.rs#L137).
- `drasi_contracts::data::RecordImage` — enum; [source](../../components/contracts/src/data.rs#L278).
- `drasi_contracts::data::RecordReference` — struct; [source](../../components/contracts/src/data.rs#L336).
- `drasi_contracts::data::RecordValidationError` — struct; [source](../../components/contracts/src/data.rs#L289).
- `drasi_contracts::data::RecordValidator` — trait; [source](../../components/contracts/src/data.rs#L314).
- `drasi_contracts::data::ResourceId` — struct; [source](../../components/contracts/src/data.rs#L89).
- `drasi_contracts::data::Schema` — struct; [source](../../components/contracts/src/data.rs#L367).
- `drasi_contracts::data::SchemaDescriptor` — struct; [source](../../components/contracts/src/data.rs#L178).
- `drasi_contracts::data::SchemaFingerprint` — struct; [source](../../components/contracts/src/data.rs#L167).
- `drasi_contracts::data::SchemaId` — struct; [source](../../components/contracts/src/data.rs#L84).
- `drasi_contracts::data::SchemaSpecification` — struct; [source](../../components/contracts/src/data.rs#L238).
- `drasi_contracts::data::SchemaVersion` — struct; [source](../../components/contracts/src/data.rs#L150).
- `drasi_contracts::data::UpdateSemantics` — enum; [source](../../components/contracts/src/data.rs#L445).
- `drasi_contracts::data::element_image::ElementImage` — enum; [source](../../components/contracts/src/data/element_image.rs#L61).
- `drasi_contracts::data::element_image::ElementImageError` — enum; [source](../../components/contracts/src/data/element_image.rs#L27).
- `drasi_contracts::data::element_patch::ElementPatch` — struct; [source](../../components/contracts/src/data/element_patch.rs#L94).
- `drasi_contracts::data::element_patch::ElementPatchError` — enum; [source](../../components/contracts/src/data/element_patch.rs#L57).
- `drasi_contracts::data::element_patch::ElementPatchKind` — enum; [source](../../components/contracts/src/data/element_patch.rs#L23).
- `drasi_contracts::data::graph_view::BoundOutput` — struct; [source](../../components/contracts/src/data/graph_view.rs#L581).
- `drasi_contracts::data::graph_view::ChangeNotification` — struct; [source](../../components/contracts/src/data/graph_view.rs#L263).
- `drasi_contracts::data::graph_view::ChangeRoute` — enum; [source](../../components/contracts/src/data/graph_view.rs#L101).
- `drasi_contracts::data::graph_view::GraphChange` — struct; [source](../../components/contracts/src/data/graph_view.rs#L111).
- `drasi_contracts::data::graph_view::GraphChangeBatch` — struct; [source](../../components/contracts/src/data/graph_view.rs#L588).
- `drasi_contracts::data::graph_view::GraphChangeKind` — enum; [source](../../components/contracts/src/data/graph_view.rs#L78).
- `drasi_contracts::data::graph_view::GraphElementKind` — enum; [source](../../components/contracts/src/data/graph_view.rs#L91).
- `drasi_contracts::data::graph_view::GraphViewError` — enum; [source](../../components/contracts/src/data/graph_view.rs#L53).
- `drasi_contracts::data::graph_view::OutputAlias` — struct; [source](../../components/contracts/src/data/graph_view.rs#L362).
- `drasi_contracts::data::graph_view::OutputAliases` — struct; [source](../../components/contracts/src/data/graph_view.rs#L373).
- `drasi_contracts::data::graph_view::ReactionOutput` — struct; [source](../../components/contracts/src/data/graph_view.rs#L341).
- `drasi_contracts::data::graph_view::ReactionOutputs` — struct; [source](../../components/contracts/src/data/graph_view.rs#L404).
- `drasi_contracts::data::table_key::TableKey` — struct; [source](../../components/contracts/src/data/table_key.rs#L6).
- `drasi_contracts::definition::<local@329>::Visitor` — struct; [source](../../components/contracts/src/definition.rs#L329).
- `drasi_contracts::definition::<local@425>::Visitor` — struct; [source](../../components/contracts/src/definition.rs#L425).
- `drasi_contracts::definition::Admission` — struct; [source](../../components/contracts/src/definition.rs#L508).
- `drasi_contracts::definition::BootstrapEntry` — enum; [source](../../components/contracts/src/definition.rs#L379).
- `drasi_contracts::definition::BootstrapMode` — enum; [source](../../components/contracts/src/definition.rs#L389).
- `drasi_contracts::definition::BootstrapPipe` — struct; [source](../../components/contracts/src/definition.rs#L413).
- `drasi_contracts::definition::BootstrapProvider` — struct; [source](../../components/contracts/src/definition.rs#L401).
- `drasi_contracts::definition::Completion` — enum; [source](../../components/contracts/src/definition.rs#L466).
- `drasi_contracts::definition::ComponentEntry` — struct; [source](../../components/contracts/src/definition.rs#L217).
- `drasi_contracts::definition::Delivery` — struct; [source](../../components/contracts/src/definition.rs#L531).
- `drasi_contracts::definition::FailureScope` — enum; [source](../../components/contracts/src/definition.rs#L477).
- `drasi_contracts::definition::GapPolicy` — enum; [source](../../components/contracts/src/definition.rs#L497).
- `drasi_contracts::definition::GraphDefinition` — struct; [source](../../components/contracts/src/definition.rs#L42).
- `drasi_contracts::definition::Guarantee` — enum; [source](../../components/contracts/src/definition.rs#L572).
- `drasi_contracts::definition::IdentityProviderEntry` — struct; [source](../../components/contracts/src/definition.rs#L628).
- `drasi_contracts::definition::InputEntry` — enum; [source](../../components/contracts/src/definition.rs#L317).
- `drasi_contracts::definition::InputMerge` — enum; [source](../../components/contracts/src/definition.rs#L455).
- `drasi_contracts::definition::InputSettings` — struct; [source](../../components/contracts/src/definition.rs#L347).
- `drasi_contracts::definition::IsolationGroup` — struct; [source](../../components/contracts/src/definition.rs#L297).
- `drasi_contracts::definition::ParameterDefinition` — struct; [source](../../components/contracts/src/definition.rs#L198).
- `drasi_contracts::definition::PluginConfig` — type alias; [source](../../components/contracts/src/definition.rs#L39).
- `drasi_contracts::definition::Publication` — enum; [source](../../components/contracts/src/definition.rs#L444).
- `drasi_contracts::definition::RecoveryEntry` — struct; [source](../../components/contracts/src/definition.rs#L559).
- `drasi_contracts::definition::Retention` — enum; [source](../../components/contracts/src/definition.rs#L486).
- `drasi_contracts::definition::RoleSection` — enum; [source](../../components/contracts/src/definition.rs#L93).
- `drasi_contracts::definition::SecretStoreEntry` — struct; [source](../../components/contracts/src/definition.rs#L610).
- `drasi_contracts::definition::SnapshotsEntry` — struct; [source](../../components/contracts/src/definition.rs#L542).
- `drasi_contracts::definition::StepEntry` — struct; [source](../../components/contracts/src/definition.rs#L650).
- `drasi_contracts::definition::StoreEntry` — struct; [source](../../components/contracts/src/definition.rs#L589).
- `drasi_contracts::definition::StructureIssue` — struct; [source](../../components/contracts/src/definition.rs#L728); conditional: `cfg (feature = "schema")`.
- `drasi_contracts::definition::entries::<local@128>::Visitor` — struct; [source](../../components/contracts/src/definition/entries.rs#L128).
- `drasi_contracts::definition::entries::<local@220>::Visitor` — struct; [source](../../components/contracts/src/definition/entries.rs#L220).
- `drasi_contracts::definition::entries::<local@401>::Visitor` — struct; [source](../../components/contracts/src/definition/entries.rs#L401).
- `drasi_contracts::definition::entries::<local@519>::Visitor` — struct; [source](../../components/contracts/src/definition/entries.rs#L519).
- `drasi_contracts::definition::entries::Activation` — enum; [source](../../components/contracts/src/definition/entries.rs#L551).
- `drasi_contracts::definition::entries::BootstrapWindow` — struct; [source](../../components/contracts/src/definition/entries.rs#L538).
- `drasi_contracts::definition::entries::Defaults` — struct; [source](../../components/contracts/src/definition/entries.rs#L178).
- `drasi_contracts::definition::entries::HandledBranchLatency` — struct; [source](../../components/contracts/src/definition/entries.rs#L152).
- `drasi_contracts::definition::entries::InstanceSettings` — struct; [source](../../components/contracts/src/definition/entries.rs#L10).
- `drasi_contracts::definition::entries::LagPolicy` — enum; [source](../../components/contracts/src/definition/entries.rs#L358).
- `drasi_contracts::definition::entries::LinkLimits` — struct; [source](../../components/contracts/src/definition/entries.rs#L165).
- `drasi_contracts::definition::entries::PipeEntry` — struct; [source](../../components/contracts/src/definition/entries.rs#L298).
- `drasi_contracts::definition::entries::PipeKind` — enum; [source](../../components/contracts/src/definition/entries.rs#L343).
- `drasi_contracts::definition::entries::PipeRequirement` — enum; [source](../../components/contracts/src/definition/entries.rs#L260).
- `drasi_contracts::definition::entries::PolicyEntry` — struct; [source](../../components/contracts/src/definition/entries.rs#L441).
- `drasi_contracts::definition::entries::QosRecovery` — struct; [source](../../components/contracts/src/definition/entries.rs#L420).
- `drasi_contracts::definition::entries::QosRecoveryKind` — enum; [source](../../components/contracts/src/definition/entries.rs#L432).
- `drasi_contracts::definition::entries::Sampling` — enum; [source](../../components/contracts/src/definition/entries.rs#L105).
- `drasi_contracts::definition::entries::SamplingName` — enum; [source](../../components/contracts/src/definition/entries.rs#L115).
- `drasi_contracts::definition::entries::SnapshotDefaults` — struct; [source](../../components/contracts/src/definition/entries.rs#L285).
- `drasi_contracts::definition::entries::StartAfter` — struct; [source](../../components/contracts/src/definition/entries.rs#L390).
- `drasi_contracts::definition::entries::StateStoreByRole` — struct; [source](../../components/contracts/src/definition/entries.rs#L238).
- `drasi_contracts::definition::entries::StateStoreDefault` — enum; [source](../../components/contracts/src/definition/entries.rs#L208).
- `drasi_contracts::definition::entries::StateTransfer` — enum; [source](../../components/contracts/src/definition/entries.rs#L480).
- `drasi_contracts::definition::entries::StateTransferName` — enum; [source](../../components/contracts/src/definition/entries.rs#L490).
- `drasi_contracts::definition::entries::SubscriptionStart` — enum; [source](../../components/contracts/src/definition/entries.rs#L369).
- `drasi_contracts::definition::entries::SubscriptionStartName` — enum; [source](../../components/contracts/src/definition/entries.rs#L379).
- `drasi_contracts::definition::entries::TelemetryEntry` — struct; [source](../../components/contracts/src/definition/entries.rs#L49).
- `drasi_contracts::definition::entries::TelemetryProfileName` — enum; [source](../../components/contracts/src/definition/entries.rs#L90).
- `drasi_contracts::definition::entries::TemporaryFileLimits` — struct; [source](../../components/contracts/src/definition/entries.rs#L508).
- `drasi_contracts::definition::entries::TemporaryFileTransfer` — struct; [source](../../components/contracts/src/definition/entries.rs#L499).
- `drasi_contracts::definition::markers::DerivedSetting` — enum; [source](../../components/contracts/src/definition/markers.rs#L41).
- `drasi_contracts::definition::markers::NestedKind` — enum; [source](../../components/contracts/src/definition/markers.rs#L153).
- `drasi_contracts::definition::markers::RecordNamespace` — enum; [source](../../components/contracts/src/definition/markers.rs#L139).
- `drasi_contracts::definition::markers::ReferenceTarget` — enum; [source](../../components/contracts/src/definition/markers.rs#L117).
- `drasi_contracts::definition::setting::Setting` — enum; [source](../../components/contracts/src/definition/setting.rs#L29).
- `drasi_contracts::definition::written::Entry` — struct; [source](../../components/contracts/src/definition/written.rs#L12).
- `drasi_contracts::delivery::CursorEpoch` — enum; [source](../../components/contracts/src/delivery.rs#L57).
- `drasi_contracts::delivery::DeliveryBatch` — struct; [source](../../components/contracts/src/delivery.rs#L431).
- `drasi_contracts::delivery::DeliveryBatchIdentity` — struct; [source](../../components/contracts/src/delivery.rs#L154).
- `drasi_contracts::delivery::DeliveryGuarantee` — enum; [source](../../components/contracts/src/delivery.rs#L16).
- `drasi_contracts::delivery::DeliveryHandler` — trait; [source](../../components/contracts/src/delivery.rs#L387).
- `drasi_contracts::delivery::DeliveryId` — struct; [source](../../components/contracts/src/delivery.rs#L124).
- `drasi_contracts::delivery::DeliveryItem` — struct; [source](../../components/contracts/src/delivery.rs#L143).
- `drasi_contracts::delivery::DeliveryPosition` — struct; [source](../../components/contracts/src/delivery.rs#L322).
- `drasi_contracts::delivery::DeliveryScope` — struct; [source](../../components/contracts/src/delivery.rs#L80).
- `drasi_contracts::delivery::failure::DeliveryFailure` — struct; [source](../../components/contracts/src/delivery/failure.rs#L72).
- `drasi_contracts::delivery::failure::DeliveryFailureClass` — enum; [source](../../components/contracts/src/delivery/failure.rs#L29).
- `drasi_contracts::delivery::failure::PermanentFailurePolicy` — enum; [source](../../components/contracts/src/delivery/failure.rs#L150).
- `drasi_contracts::error::ContractError` — enum; [source](../../components/contracts/src/error.rs#L20).
- `drasi_contracts::error::OperationFailures` — struct; [source](../../components/contracts/src/error.rs#L130).
- `drasi_contracts::error::Result` — type alias; [source](../../components/contracts/src/error.rs#L127).
- `drasi_contracts::graph::admission::AdmissionReceipt` — struct; [source](../../components/contracts/src/graph/admission.rs#L117).
- `drasi_contracts::graph::admission::AdmissionRejection` — enum; [source](../../components/contracts/src/graph/admission.rs#L64).
- `drasi_contracts::graph::admission::PipeError` — enum; [source](../../components/contracts/src/graph/admission.rs#L7).
- `drasi_contracts::graph::admission::ProducerSession` — struct; [source](../../components/contracts/src/graph/admission.rs#L104).
- `drasi_contracts::graph::admission::ProducerStatus` — struct; [source](../../components/contracts/src/graph/admission.rs#L132).
- `drasi_contracts::graph::exchange::ControlOperation` — enum; [source](../../components/contracts/src/graph/exchange.rs#L31).
- `drasi_contracts::graph::exchange::QueryResult` — struct; [source](../../components/contracts/src/graph/exchange.rs#L245).
- `drasi_contracts::graph::exchange::ResultDiff` — enum; [source](../../components/contracts/src/graph/exchange.rs#L186).
- `drasi_contracts::graph::exchange::SourceControl` — enum; [source](../../components/contracts/src/graph/exchange.rs#L13).
- `drasi_contracts::graph::exchange::SourceEvent` — enum; [source](../../components/contracts/src/graph/exchange.rs#L42).
- `drasi_contracts::graph::exchange::SourceEventParts` — struct; [source](../../components/contracts/src/graph/exchange.rs#L141).
- `drasi_contracts::graph::exchange::SourceEventWrapper` — struct; [source](../../components/contracts/src/graph/exchange.rs#L51).
- `drasi_contracts::graph::input_position::InputPositionComparator` — trait; [source](../../components/contracts/src/graph/input_position.rs#L7).
- `drasi_contracts::graph::input_position::InputPositionPolicy` — struct; [source](../../components/contracts/src/graph/input_position.rs#L22).
- `drasi_contracts::graph::port_formats::CataloguePort` — struct; [source](../../components/contracts/src/graph/port_formats.rs#L55).
- `drasi_contracts::graph::port_formats::PortFormatAlternative` — struct; [source](../../components/contracts/src/graph/port_formats.rs#L45).
- `drasi_contracts::graph::port_formats::PortFormatCatalogue` — struct; [source](../../components/contracts/src/graph/port_formats.rs#L68).
- `drasi_contracts::graph::port_formats::PortOverride` — struct; [source](../../components/contracts/src/graph/port_formats.rs#L62).
- `drasi_contracts::graph::ports::<local@269>::Specification` — struct; [source](../../components/contracts/src/graph/ports.rs#L269).
- `drasi_contracts::graph::ports::ComponentDescriptor` — struct; [source](../../components/contracts/src/graph/ports.rs#L252).
- `drasi_contracts::graph::ports::OutputProgress` — enum; [source](../../components/contracts/src/graph/ports.rs#L29).
- `drasi_contracts::graph::ports::PipeCapabilities` — struct; [source](../../components/contracts/src/graph/ports.rs#L88).
- `drasi_contracts::graph::ports::PipeCapability` — enum; [source](../../components/contracts/src/graph/ports.rs#L41).
- `drasi_contracts::graph::ports::PipeRequirements` — struct; [source](../../components/contracts/src/graph/ports.rs#L70).
- `drasi_contracts::graph::ports::PortDescriptor` — struct; [source](../../components/contracts/src/graph/ports.rs#L178).
- `drasi_contracts::graph::ports::PortDirection` — enum; [source](../../components/contracts/src/graph/ports.rs#L23).
- `drasi_contracts::graph::ports::PortKind` — enum; [source](../../components/contracts/src/graph/ports.rs#L159).
- `drasi_contracts::graph::primary_ports::PortPrimaries` — struct; [source](../../components/contracts/src/graph/primary_ports.rs#L25).
- `drasi_contracts::graph::producer_identity::GraphProducerIdentity` — struct; [source](../../components/contracts/src/graph/producer_identity.rs#L12).
- `drasi_contracts::graph::producer_identity::GraphProducerProgress` — struct; [source](../../components/contracts/src/graph/producer_identity.rs#L202).
- `drasi_contracts::graph::producer_identity::PositionError` — enum; [source](../../components/contracts/src/graph/producer_identity.rs#L162).
- `drasi_contracts::graph::scheduling::CommittedSchedule` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L148).
- `drasi_contracts::graph::scheduling::Deadline` — enum; [source](../../components/contracts/src/graph/scheduling.rs#L194).
- `drasi_contracts::graph::scheduling::FutureWakeup` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L199).
- `drasi_contracts::graph::scheduling::PhysicalClock` — trait; [source](../../components/contracts/src/graph/scheduling.rs#L126).
- `drasi_contracts::graph::scheduling::Schedule` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L143).
- `drasi_contracts::graph::scheduling::ScheduledRequest` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L25).
- `drasi_contracts::graph::scheduling::ScheduledWork` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L75).
- `drasi_contracts::graph::scheduling::ScheduledWorkToken` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L50).
- `drasi_contracts::graph::scheduling::SystemPhysicalClock` — struct; [source](../../components/contracts/src/graph/scheduling.rs#L132).
- `drasi_contracts::internal::change::ProcessingContext` — struct; [source](../../components/contracts/src/internal/change.rs#L27).
- `drasi_contracts::internal::change::ProcessingContextNode` — struct; [source](../../components/contracts/src/internal/change.rs#L21).
- `drasi_contracts::internal::change::StableIdBuilder` — struct; [source](../../components/contracts/src/internal/change.rs#L74).
- `drasi_contracts::internal::typed_change::AddedRecord` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L236).
- `drasi_contracts::internal::typed_change::ChangeContractError` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L353).
- `drasi_contracts::internal::typed_change::ChangeEnvelope` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L860).
- `drasi_contracts::internal::typed_change::ChangeSchema` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L101).
- `drasi_contracts::internal::typed_change::ChangeSchemaKind` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L72).
- `drasi_contracts::internal::typed_change::ChangeSet` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L370).
- `drasi_contracts::internal::typed_change::ChangeSetId` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L179).
- `drasi_contracts::internal::typed_change::ChangeSetRef` — type alias; [source](../../components/contracts/src/internal/typed_change.rs#L50).
- `drasi_contracts::internal::typed_change::DeletedRecord` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L320).
- `drasi_contracts::internal::typed_change::GraphRecord` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L191).
- `drasi_contracts::internal::typed_change::RecordData` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L208).
- `drasi_contracts::internal::typed_change::RecordIdentity` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L185).
- `drasi_contracts::internal::typed_change::SchemaFingerprint` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L92).
- `drasi_contracts::internal::typed_change::SchemaRef` — type alias; [source](../../components/contracts/src/internal/typed_change.rs#L51).
- `drasi_contracts::internal::typed_change::SchemaVersion` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L78).
- `drasi_contracts::internal::typed_change::StableIdBuilder` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L937).
- `drasi_contracts::internal::typed_change::SystemMetadata` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L625).
- `drasi_contracts::internal::typed_change::SystemMetadataExtensions` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L590).
- `drasi_contracts::internal::typed_change::TraceMetadata` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L564).
- `drasi_contracts::internal::typed_change::UpdateMetadata` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L220).
- `drasi_contracts::internal::typed_change::UpdateSemantics` — enum; [source](../../components/contracts/src/internal/typed_change.rs#L214).
- `drasi_contracts::internal::typed_change::UpdatedRecord` — struct; [source](../../components/contracts/src/internal/typed_change.rs#L265).
- `drasi_contracts::internal::typed_change::adapters::ChangeAdapterError` — enum; [source](../../components/contracts/src/internal/typed_change/adapters.rs#L42).
- `drasi_contracts::internal::typed_change::adapters::QueryEnvelopeMetadata` — struct; [source](../../components/contracts/src/internal/typed_change/adapters.rs#L69).
- `drasi_contracts::internal::typed_change::canonical::CanonicalEncoder` — struct; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L68).
- `drasi_contracts::internal::typed_change::canonical::CanonicalEncodingError` — enum; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L40).
- `drasi_contracts::internal::typed_change::canonical::FloatBitsCapture` — struct; [source](../../components/contracts/src/internal/typed_change/canonical.rs#L659).
- `drasi_contracts::output::follow::OutputFollow` — trait; [source](../../components/contracts/src/output/follow.rs#L52).
- `drasi_contracts::output::follow::OutputFollowHub` — struct; [source](../../components/contracts/src/output/follow.rs#L205).
- `drasi_contracts::output::follow::OutputFollowLimits` — struct; [source](../../components/contracts/src/output/follow.rs#L26).
- `drasi_contracts::output::follow::OutputSnapshotFollow` — struct; [source](../../components/contracts/src/output/follow.rs#L66).
- `drasi_contracts::output::follow::ReadResult` — type alias; [source](../../components/contracts/src/output/follow.rs#L24).
- `drasi_contracts::output::follow::SnapshotFollowProvider` — trait; [source](../../components/contracts/src/output/follow.rs#L89).
- `drasi_contracts::output::follow::Tail` — struct; [source](../../components/contracts/src/output/follow.rs#L157).
- `drasi_contracts::output::follow::TailFailure` — enum; [source](../../components/contracts/src/output/follow.rs#L106).
- `drasi_contracts::output::follow::TailReader` — struct; [source](../../components/contracts/src/output/follow.rs#L172).
- `drasi_contracts::output::follow::TailState` — struct; [source](../../components/contracts/src/output/follow.rs#L140).
- `drasi_contracts::output::identity::Candidate` — struct; [source](../../components/contracts/src/output/identity.rs#L125).
- `drasi_contracts::output::identity::Producer` — enum; [source](../../components/contracts/src/output/identity.rs#L54).
- `drasi_contracts::output::identity::ReplayRejection` — enum; [source](../../components/contracts/src/output/identity.rs#L38).
- `drasi_contracts::output::read::IndependentStateProvider` — trait; [source](../../components/contracts/src/output/read.rs#L463).
- `drasi_contracts::output::read::InputBinding` — struct; [source](../../components/contracts/src/output/read.rs#L102).
- `drasi_contracts::output::read::OutputCapability` — enum; [source](../../components/contracts/src/output/read.rs#L126).
- `drasi_contracts::output::read::OutputCursor` — struct; [source](../../components/contracts/src/output/read.rs#L206).
- `drasi_contracts::output::read::OutputEndpoint` — struct; [source](../../components/contracts/src/output/read.rs#L84).
- `drasi_contracts::output::read::OutputNamespace` — struct; [source](../../components/contracts/src/output/read.rs#L27).
- `drasi_contracts::output::read::OutputPortReaders` — struct; [source](../../components/contracts/src/output/read.rs#L539).
- `drasi_contracts::output::read::OutputReadError` — enum; [source](../../components/contracts/src/output/read.rs#L147).
- `drasi_contracts::output::read::OutputReaders` — struct; [source](../../components/contracts/src/output/read.rs#L575).
- `drasi_contracts::output::read::OutputReplay` — struct; [source](../../components/contracts/src/output/read.rs#L372).
- `drasi_contracts::output::read::OutputSnapshot` — struct; [source](../../components/contracts/src/output/read.rs#L295).
- `drasi_contracts::output::read::ReplayProvider` — trait; [source](../../components/contracts/src/output/read.rs#L522).
- `drasi_contracts::output::read::SnapshotProvider` — trait; [source](../../components/contracts/src/output/read.rs#L448).
- `drasi_contracts::output::read::StateProjector` — trait; [source](../../components/contracts/src/output/read.rs#L477).
- `drasi_contracts::output::read::StateScan` — type alias; [source](../../components/contracts/src/output/read.rs#L456).
- `drasi_contracts::output::read::WeakOutputPortReaders` — struct; [source](../../components/contracts/src/output/read.rs#L740).
- `drasi_contracts::output::read::WeakOutputReaders` — struct; [source](../../components/contracts/src/output/read.rs#L862).
- `drasi_contracts::query::configuration::GraphQueryLanguage` — enum; [source](../../components/contracts/src/query/configuration.rs#L13).
- `drasi_contracts::query::configuration::QueryConfigurationSource` — trait; [source](../../components/contracts/src/query/configuration.rs#L157).
- `drasi_contracts::query::configuration::QueryExecutionSettings` — struct; [source](../../components/contracts/src/query/configuration.rs#L136).
- `drasi_contracts::query::configuration::QueryInputConfig` — struct; [source](../../components/contracts/src/query/configuration.rs#L23).
- `drasi_contracts::query::configuration::QueryResultConfig` — struct; [source](../../components/contracts/src/query/configuration.rs#L108).
- `drasi_contracts::query::identity::IdentityRecord` — struct; [source](../../components/contracts/src/query/identity.rs#L70).
- `drasi_contracts::query::identity::QueryIdentityError` — enum; [source](../../components/contracts/src/query/identity.rs#L50).
- `drasi_contracts::query::identity::QueryRecoveryIdentity` — struct; [source](../../components/contracts/src/query/identity.rs#L23).
- `drasi_contracts::query::joins::QueryJoinConfig` — struct; [source](../../components/contracts/src/query/joins.rs#L9).
- `drasi_contracts::query::joins::QueryJoinKeyConfig` — struct; [source](../../components/contracts/src/query/joins.rs#L36).
- `drasi_contracts::query::read::QueryDescription` — struct; [source](../../components/contracts/src/query/read.rs#L18).
- `drasi_contracts::query::read::QueryOutputObservation` — struct; [source](../../components/contracts/src/query/read.rs#L57).
- `drasi_contracts::query::read::QueryOutputView` — struct; [source](../../components/contracts/src/query/read.rs#L44).
- `drasi_contracts::query::read::QueryViewProvider` — trait; [source](../../components/contracts/src/query/read.rs#L108).
- `drasi_contracts::query::recovery::QueryHistoryError` — enum; [source](../../components/contracts/src/query/recovery.rs#L43).
- `drasi_contracts::query::recovery::QueryOptions` — struct; [source](../../components/contracts/src/query/recovery.rs#L143).
- `drasi_contracts::query::recovery::QueryPublicationMode` — enum; [source](../../components/contracts/src/query/recovery.rs#L130).
- `drasi_contracts::query::recovery::QueryRecoveryError` — enum; [source](../../components/contracts/src/query/recovery.rs#L152).
- `drasi_contracts::query::recovery::QueryRecoveryHead` — struct; [source](../../components/contracts/src/query/recovery.rs#L8).
- `drasi_contracts::query::recovery::QueryRecoveryPolicy` — enum; [source](../../components/contracts/src/query/recovery.rs#L120).
- `drasi_contracts::query::recovery::QueryRecoveryReader` — trait; [source](../../components/contracts/src/query/recovery.rs#L85).
- `drasi_contracts::query::recovery::QueryRecoveryView` — struct; [source](../../components/contracts/src/query/recovery.rs#L19).
- `drasi_contracts::query::snapshot::QueryResultSnapshot` — struct; [source](../../components/contracts/src/query/snapshot.rs#L6).
- `drasi_contracts::resources::ResourceEntry` — enum; [source](../../components/contracts/src/resources.rs#L34).
- `drasi_contracts::resources::ResourceEntryError` — enum; [source](../../components/contracts/src/resources.rs#L171).
- `drasi_contracts::resources::providers::ProviderReference` — enum; [source](../../components/contracts/src/resources/providers.rs#L95).
- `drasi_contracts::resources::providers::ProviderSelector` — struct; [source](../../components/contracts/src/resources/providers.rs#L16).
- `drasi_contracts::resources::qos::QosChannelSettings` — struct; [source](../../components/contracts/src/resources/qos.rs#L29).
- `drasi_contracts::resources::qos::QosRecovery` — enum; [source](../../components/contracts/src/resources/qos.rs#L57).
- `drasi_contracts::resources::qos::QosRetention` — enum; [source](../../components/contracts/src/resources/qos.rs#L18).
- `drasi_contracts::resources::qos::SharedQos` — struct; [source](../../components/contracts/src/resources/qos.rs#L86).
- `drasi_contracts::resources::services::DeliveryReaction` — struct; [source](../../components/contracts/src/resources/services.rs#L13).
- `drasi_contracts::resources::services::OutputSnapshotSelector` — struct; [source](../../components/contracts/src/resources/services.rs#L33).
- `drasi_contracts::resources::services::OutputSnapshots` — struct; [source](../../components/contracts/src/resources/services.rs#L49).
- `drasi_contracts::resources::services::SourceTimeMergeStorage` — struct; [source](../../components/contracts/src/resources/services.rs#L72).
- `drasi_contracts::runtime::pause::PauseControl` — struct; [source](../../components/contracts/src/runtime/pause.rs#L42).
- `drasi_contracts::runtime::pause::PauseGate` — struct; [source](../../components/contracts/src/runtime/pause.rs#L210).
- `drasi_contracts::runtime::pause::PauseState` — enum; [source](../../components/contracts/src/runtime/pause.rs#L25).
- `drasi_contracts::runtime::pause::Request` — struct; [source](../../components/contracts/src/runtime/pause.rs#L36).
- `drasi_contracts::runtime::reconnect::Backoff` — struct; [source](../../components/contracts/src/runtime/reconnect.rs#L81).
- `drasi_contracts::runtime::reconnect::BackoffPolicy` — struct; [source](../../components/contracts/src/runtime/reconnect.rs#L36).
- `drasi_contracts::runtime::reconnect::Pacing` — struct; [source](../../components/contracts/src/runtime/reconnect.rs#L158).
- `drasi_contracts::runtime::reconnect::Reconnect` — trait; [source](../../components/contracts/src/runtime/reconnect.rs#L212).
- `drasi_contracts::runtime::reconnect::ReconnectStatus` — enum; [source](../../components/contracts/src/runtime/reconnect.rs#L202).
- `drasi_contracts::runtime::reconnect::Reconnection` — struct; [source](../../components/contracts/src/runtime/reconnect.rs#L236).
- `drasi_contracts::runtime::workers::Observed` — struct; [source](../../components/contracts/src/runtime/workers.rs#L99).
- `drasi_contracts::runtime::workers::WorkerAlreadyOwned` — struct; [source](../../components/contracts/src/runtime/workers.rs#L139).
- `drasi_contracts::runtime::workers::WorkerCleanupError` — enum; [source](../../components/contracts/src/runtime/workers.rs#L361).
- `drasi_contracts::runtime::workers::WorkerCompletion` — enum; [source](../../components/contracts/src/runtime/workers.rs#L350).
- `drasi_contracts::runtime::workers::WorkerPanicObserver` — type alias; [source](../../components/contracts/src/runtime/workers.rs#L23).
- `drasi_contracts::runtime::workers::WorkerPanicScope` — struct; [source](../../components/contracts/src/runtime/workers.rs#L35).
- `drasi_contracts::runtime::workers::snapshot::SnapshotRun` — struct; [source](../../components/contracts/src/runtime/workers/snapshot.rs#L51).
- `drasi_contracts::runtime::workers::snapshot::SnapshotWorker` — struct; [source](../../components/contracts/src/runtime/workers/snapshot.rs#L27).
- `drasi_contracts::runtime::workers::stop::Shutdown` — enum; [source](../../components/contracts/src/runtime/workers/stop.rs#L10).
- `drasi_contracts::runtime::workers::stop::StopRequest` — struct; [source](../../components/contracts/src/runtime/workers/stop.rs#L69).
- `drasi_contracts::runtime::workers::stop::StopSignal` — struct; [source](../../components/contracts/src/runtime/workers/stop.rs#L30).
- `drasi_contracts::secret::SecretString` — struct; [source](../../components/contracts/src/secret.rs#L8).
- `drasi_contracts::source::failure::SourceFailure` — enum; [source](../../components/contracts/src/source/failure.rs#L12).
- `drasi_contracts::source::progress::SourceProgressKey` — enum; [source](../../components/contracts/src/source/progress.rs#L10).
- `drasi_contracts::source::progress::SourceProgressProvider` — trait; [source](../../components/contracts/src/source/progress.rs#L103).
- `drasi_contracts::source::progress::SourceProgressSnapshot` — struct; [source](../../components/contracts/src/source/progress.rs#L31).
- `drasi_contracts::source::progress::SourceProgressUpdates` — trait; [source](../../components/contracts/src/source/progress.rs#L74).
- `drasi_contracts::source::progress::SourceProgressView` — struct; [source](../../components/contracts/src/source/progress.rs#L126).
- `drasi_contracts::source::schema::SourceSchemaReader` — trait; [source](../../components/contracts/src/source/schema.rs#L9).
- `drasi_contracts::source::transaction::ContextScope` — struct; [source](../../components/contracts/src/source/transaction.rs#L75).
- `drasi_contracts::source::transaction::Current` — struct; [source](../../components/contracts/src/source/transaction.rs#L676).
- `drasi_contracts::source::transaction::Group` — struct; [source](../../components/contracts/src/source/transaction.rs#L243).
- `drasi_contracts::source::transaction::PreparedSourceTransaction` — struct; [source](../../components/contracts/src/source/transaction.rs#L518).
- `drasi_contracts::source::transaction::ReplayProgress` — struct; [source](../../components/contracts/src/source/transaction.rs#L48).
- `drasi_contracts::source::transaction::SourceTransaction` — struct; [source](../../components/contracts/src/source/transaction.rs#L548).
- `drasi_contracts::source::transaction::SourceTransactionBuilder` — struct; [source](../../components/contracts/src/source/transaction.rs#L390).
- `drasi_contracts::source::transaction::SourceTransactionCodec` — struct; [source](../../components/contracts/src/source/transaction.rs#L681).
- `drasi_contracts::source::transaction::SourceTransactionError` — enum; [source](../../components/contracts/src/source/transaction.rs#L152).
- `drasi_contracts::source::transaction::SourceTransactionLimit` — enum; [source](../../components/contracts/src/source/transaction.rs#L146).
- `drasi_contracts::source::transaction::SourceTransactionLimits` — struct; [source](../../components/contracts/src/source/transaction.rs#L127).
- `drasi_contracts::source::transaction::SourceTransactionMetadata` — struct; [source](../../components/contracts/src/source/transaction.rs#L649).
- `drasi_contracts::source::transaction::StoredFrame` — struct; [source](../../components/contracts/src/source/transaction.rs#L277).
- `drasi_contracts::source::transaction::StoredOperation` — enum; [source](../../components/contracts/src/source/transaction.rs#L289).
- `drasi_contracts::source::transaction::StoredRecord` — struct; [source](../../components/contracts/src/source/transaction.rs#L297).
- `drasi_contracts::source::transaction::TransactionContext` — struct; [source](../../components/contracts/src/source/transaction.rs#L57).
- `drasi_contracts::telemetry::<local@242>::Visitor` — struct; [source](../../components/contracts/src/telemetry.rs#L242).
- `drasi_contracts::telemetry::BatchTraceParent` — struct; [source](../../components/contracts/src/telemetry.rs#L102).
- `drasi_contracts::telemetry::ResolvedTelemetry` — struct; [source](../../components/contracts/src/telemetry.rs#L466).
- `drasi_contracts::telemetry::Result` — type alias; [source](../../components/contracts/src/telemetry.rs#L65).
- `drasi_contracts::telemetry::RootSampling` — enum; [source](../../components/contracts/src/telemetry.rs#L212).
- `drasi_contracts::telemetry::SamplingRatio` — struct; [source](../../components/contracts/src/telemetry.rs#L283).
- `drasi_contracts::telemetry::ScopedComponent` — struct; [source](../../components/contracts/src/telemetry.rs#L577).
- `drasi_contracts::telemetry::TelemetryError` — enum; [source](../../components/contracts/src/telemetry.rs#L41).
- `drasi_contracts::telemetry::TelemetryProfile` — enum; [source](../../components/contracts/src/telemetry.rs#L164).
- `drasi_contracts::telemetry::TelemetryScope` — struct; [source](../../components/contracts/src/telemetry.rs#L633).
- `drasi_contracts::telemetry::TelemetryScopeRecord` — struct; [source](../../components/contracts/src/telemetry.rs#L642).
- `drasi_contracts::telemetry::TelemetrySettings` — struct; [source](../../components/contracts/src/telemetry.rs#L321).
- `drasi_contracts::telemetry::TraceLinkLimits` — struct; [source](../../components/contracts/src/telemetry.rs#L68).
- `drasi_contracts::telemetry::catalogue::MetricDefinition` — struct; [source](../../components/contracts/src/telemetry/catalogue.rs#L200).
- `drasi_contracts::telemetry::catalogue::MetricKind` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L22).
- `drasi_contracts::telemetry::catalogue::MetricUnit` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L33).
- `drasi_contracts::telemetry::catalogue::ObservationDetail` — enum; [source](../../components/contracts/src/telemetry/catalogue.rs#L9).
- `drasi_contracts::telemetry::catalogue::SpanDefinition` — struct; [source](../../components/contracts/src/telemetry/catalogue.rs#L141).
- `drasi_contracts::telemetry::execution::ExecutionContext` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L200).
- `drasi_contracts::telemetry::execution::ExecutionContextRecord` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L208).
- `drasi_contracts::telemetry::execution::TraceContext` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L15).
- `drasi_contracts::telemetry::execution::TraceContextFields` — struct; [source](../../components/contracts/src/telemetry/execution.rs#L25).
- `drasi_contracts::telemetry::execution_scope::ComponentExecutionScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L72).
- `drasi_contracts::telemetry::execution_scope::EnteredScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L343).
- `drasi_contracts::telemetry::execution_scope::ExecutionScope` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L81).
- `drasi_contracts::telemetry::execution_scope::ScopedExecution` — struct; [source](../../components/contracts/src/telemetry/execution_scope.rs#L359).
- `drasi_contracts::telemetry::execution_scope::TraceContextAdapter` — trait; [source](../../components/contracts/src/telemetry/execution_scope.rs#L19).
- `drasi_contracts::telemetry::execution_scope::TraceContextGuard` — trait; [source](../../components/contracts/src/telemetry/execution_scope.rs#L14).
- `drasi_contracts::telemetry::facade::Context` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L90).
- `drasi_contracts::telemetry::facade::MetricRegistrationContext` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L95).
- `drasi_contracts::telemetry::facade::PluginMetricDefinition` — struct; [source](../../components/contracts/src/telemetry/facade.rs#L17).
- `drasi_contracts::telemetry::facade::RegisteredMetric` — enum; [source](../../components/contracts/src/telemetry/facade.rs#L30).
- `drasi_contracts::telemetry::handled_branch::Branch` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L256).
- `drasi_contracts::telemetry::handled_branch::HandledBranchContext` — enum; [source](../../components/contracts/src/telemetry/handled_branch.rs#L122).
- `drasi_contracts::telemetry::handled_branch::HandledBranchDiagnostics` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L210).
- `drasi_contracts::telemetry::handled_branch::HandledBranchKey` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L241).
- `drasi_contracts::telemetry::handled_branch::HandledBranchLease` — trait; [source](../../components/contracts/src/telemetry/handled_branch.rs#L31).
- `drasi_contracts::telemetry::handled_branch::HandledBranchLimits` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L172).
- `drasi_contracts::telemetry::handled_branch::HandledBranchOutput` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L134).
- `drasi_contracts::telemetry::handled_branch::HandledBranchToken` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L20).
- `drasi_contracts::telemetry::handled_branch::HandledBranchTracker` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L286).
- `drasi_contracts::telemetry::handled_branch::HandledBranchTransport` — trait; [source](../../components/contracts/src/telemetry/handled_branch.rs#L68).
- `drasi_contracts::telemetry::handled_branch::HandledBranchUnavailable` — enum; [source](../../components/contracts/src/telemetry/handled_branch.rs#L103).
- `drasi_contracts::telemetry::handled_branch::LocalLease` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L683).
- `drasi_contracts::telemetry::handled_branch::Origin` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L264).
- `drasi_contracts::telemetry::handled_branch::Resolver` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L715).
- `drasi_contracts::telemetry::handled_branch::State` — struct; [source](../../components/contracts/src/telemetry/handled_branch.rs#L272).
- `drasi_contracts::telemetry::lifetime::<local@272>::Reporting` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L272).
- `drasi_contracts::telemetry::lifetime::Diagnostics` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L213).
- `drasi_contracts::telemetry::lifetime::Lifetime` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L22).
- `drasi_contracts::telemetry::lifetime::TelemetryDiagnostics` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L218).
- `drasi_contracts::telemetry::lifetime::TelemetryLifetime` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L15).
- `drasi_contracts::telemetry::lifetime::TelemetryLoss` — enum; [source](../../components/contracts/src/telemetry/lifetime.rs#L154).
- `drasi_contracts::telemetry::lifetime::TelemetryLossSnapshot` — struct; [source](../../components/contracts/src/telemetry/lifetime.rs#L192).
- `drasi_contracts::telemetry::lifetime::TelemetryRetirement` — trait; [source](../../components/contracts/src/telemetry/lifetime.rs#L28).
- `drasi_contracts::telemetry::otel::OpenTelemetryContextAdapter` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L21); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel::OperationSampling` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L26); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel::TelemetrySampler` — struct; [source](../../components/contracts/src/telemetry/otel.rs#L32); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor` — struct; [source](../../components/contracts/src/telemetry/otel_completed.rs#L30); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::otel_completed::Shared` — struct; [source](../../components/contracts/src/telemetry/otel_completed.rs#L24); conditional: `cfg (feature = "otel-context")`.
- `drasi_contracts::telemetry::plugin::CollectedSpan` — struct; [source](../../components/contracts/src/telemetry/plugin.rs#L235).
- `drasi_contracts::telemetry::plugin::CompletedSpanProcessor` — trait; [source](../../components/contracts/src/telemetry/plugin.rs#L248).
- `drasi_contracts::telemetry::plugin::PluginTelemetry` — struct; [source](../../components/contracts/src/telemetry/plugin.rs#L116).
- `drasi_contracts::telemetry::plugin::PluginTelemetryBackend` — trait; [source](../../components/contracts/src/telemetry/plugin.rs#L12).
- `drasi_contracts::telemetry::query::QueryObservation` — trait; [source](../../components/contracts/src/telemetry/query.rs#L157).
- `drasi_contracts::telemetry::query::QueryObservationEvent` — enum; [source](../../components/contracts/src/telemetry/query.rs#L108).
- `drasi_contracts::telemetry::query::QueryObservationKind` — enum; [source](../../components/contracts/src/telemetry/query.rs#L20).
- `drasi_contracts::telemetry::query::QueryObservationOutcome` — enum; [source](../../components/contracts/src/telemetry/query.rs#L73).
- `drasi_contracts::telemetry::query::QueryObservationPhase` — enum; [source](../../components/contracts/src/telemetry/query.rs#L9).
- `drasi_contracts::telemetry::query::QueryObservationRequest` — struct; [source](../../components/contracts/src/telemetry/query.rs#L45).
- `drasi_contracts::telemetry::query::QueryObservationResult` — struct; [source](../../components/contracts/src/telemetry/query.rs#L84).
- `drasi_contracts::telemetry::records::<local@658>::Text` — struct; [source](../../components/contracts/src/telemetry/records.rs#L658).
- `drasi_contracts::telemetry::records::<local@675>::Sequence` — struct; [source](../../components/contracts/src/telemetry/records.rs#L675).
- `drasi_contracts::telemetry::records::CompletedSpan` — struct; [source](../../components/contracts/src/telemetry/records.rs#L173).
- `drasi_contracts::telemetry::records::PluginMetricHandle` — struct; [source](../../components/contracts/src/telemetry/records.rs#L363).
- `drasi_contracts::telemetry::records::PluginMetricRegistration` — struct; [source](../../components/contracts/src/telemetry/records.rs#L344).
- `drasi_contracts::telemetry::records::PluginMetricUpdate` — enum; [source](../../components/contracts/src/telemetry/records.rs#L367).
- `drasi_contracts::telemetry::records::PluginRootSampling` — enum; [source](../../components/contracts/src/telemetry/records.rs#L270).
- `drasi_contracts::telemetry::records::PluginTelemetryConfig` — struct; [source](../../components/contracts/src/telemetry/records.rs#L281).
- `drasi_contracts::telemetry::records::PluginTelemetryScope` — struct; [source](../../components/contracts/src/telemetry/records.rs#L316).
- `drasi_contracts::telemetry::records::RootSpanDecision` — struct; [source](../../components/contracts/src/telemetry/records.rs#L260).
- `drasi_contracts::telemetry::records::RootSpanRequest` — struct; [source](../../components/contracts/src/telemetry/records.rs#L240).
- `drasi_contracts::telemetry::records::TelemetryAttribute` — enum; [source](../../components/contracts/src/telemetry/records.rs#L120).
- `drasi_contracts::telemetry::records::TelemetryAttributes` — type alias; [source](../../components/contracts/src/telemetry/records.rs#L133).
- `drasi_contracts::telemetry::records::TelemetryLimits` — struct; [source](../../components/contracts/src/telemetry/records.rs#L29).
- `drasi_contracts::telemetry::records::TelemetryLogLevel` — enum; [source](../../components/contracts/src/telemetry/records.rs#L204).
- `drasi_contracts::telemetry::records::TelemetryLogRecord` — struct; [source](../../components/contracts/src/telemetry/records.rs#L219).
- `drasi_contracts::telemetry::records::TelemetryRecord` — trait; [source](../../components/contracts/src/telemetry/records.rs#L428).
- `drasi_contracts::telemetry::records::TelemetrySpanEvent` — struct; [source](../../components/contracts/src/telemetry/records.rs#L158).
- `drasi_contracts::telemetry::records::TelemetrySpanLink` — struct; [source](../../components/contracts/src/telemetry/records.rs#L147).
- `drasi_contracts::telemetry::records::TelemetrySpanStatus` — enum; [source](../../components/contracts/src/telemetry/records.rs#L136).
- `drasi_contracts::telemetry::records::TelemetrySubmission` — enum; [source](../../components/contracts/src/telemetry/records.rs#L90).
- `drasi_contracts::telemetry::registration::MetricRegistration` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L73).
- `drasi_contracts::telemetry::registration::MetricRegistrationGuard` — trait; [source](../../components/contracts/src/telemetry/registration.rs#L290).
- `drasi_contracts::telemetry::registration::MetricRegistrationState` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L327).
- `drasi_contracts::telemetry::registration::RegistrationLimits` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L14).
- `drasi_contracts::telemetry::registration::Registrations` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L321).
- `drasi_contracts::telemetry::registration::Schema` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L308).
- `drasi_contracts::telemetry::registration::Series` — struct; [source](../../components/contracts/src/telemetry/registration.rs#L315).
- `drasi_contracts::telemetry::scoped_metrics::<local@42>::Disabled` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L42).
- `drasi_contracts::telemetry::scoped_metrics::GaugeOperation` — enum; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L404).
- `drasi_contracts::telemetry::scoped_metrics::Instrument` — enum; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L308).
- `drasi_contracts::telemetry::scoped_metrics::LocalMetricBinding` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L125).
- `drasi_contracts::telemetry::scoped_metrics::MetricOwner` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L353).
- `drasi_contracts::telemetry::scoped_metrics::Registrations` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L119).
- `drasi_contracts::telemetry::scoped_metrics::ScopedCounter` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L367).
- `drasi_contracts::telemetry::scoped_metrics::ScopedGauge` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L410).
- `drasi_contracts::telemetry::scoped_metrics::ScopedHistogram` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L450).
- `drasi_contracts::telemetry::scoped_metrics::ScopedMetricBackend` — trait; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L21).
- `drasi_contracts::telemetry::scoped_metrics::ScopedMetricEmitter` — struct; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L32).
- `drasi_contracts::telemetry::scoped_metrics::Series` — type alias; [source](../../components/contracts/src/telemetry/scoped_metrics.rs#L117).
- `drasi_contracts::wire::binary_codec::Annotation` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L625).
- `drasi_contracts::wire::binary_codec::BinaryEnvelopeCodec` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L39).
- `drasi_contracts::wire::binary_codec::BinaryEnvelopeCodecError` — enum; [source](../../components/contracts/src/wire/binary_codec.rs#L19).
- `drasi_contracts::wire::binary_codec::Buffer` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L340).
- `drasi_contracts::wire::binary_codec::ByteCounter` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L169).
- `drasi_contracts::wire::binary_codec::Control` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L430).
- `drasi_contracts::wire::binary_codec::Descriptor` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L393).
- `drasi_contracts::wire::binary_codec::Frame` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L668).
- `drasi_contracts::wire::binary_codec::Identity` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L357).
- `drasi_contracts::wire::binary_codec::Image` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L480).
- `drasi_contracts::wire::binary_codec::LimitedBuffer` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L189).
- `drasi_contracts::wire::binary_codec::Metadata` — struct; [source](../../components/contracts/src/wire/binary_codec.rs#L416).
- `drasi_contracts::wire::binary_codec::Operation` — enum; [source](../../components/contracts/src/wire/binary_codec.rs#L525).
- `drasi_contracts::wire::binary_codec::Result` — type alias; [source](../../components/contracts/src/wire/binary_codec.rs#L37).
- `drasi_contracts::wire::binary_codec::Value` — enum; [source](../../components/contracts/src/wire/binary_codec.rs#L616).
- `drasi_contracts::wire::codec::Annotation` — struct; [source](../../components/contracts/src/wire/codec.rs#L475).
- `drasi_contracts::wire::codec::Control` — struct; [source](../../components/contracts/src/wire/codec.rs#L293).
- `drasi_contracts::wire::codec::Descriptor` — struct; [source](../../components/contracts/src/wire/codec.rs#L251).
- `drasi_contracts::wire::codec::EnvelopeCodec` — struct; [source](../../components/contracts/src/wire/codec.rs#L45).
- `drasi_contracts::wire::codec::EnvelopeCodecError` — enum; [source](../../components/contracts/src/wire/codec.rs#L31).
- `drasi_contracts::wire::codec::Frame` — struct; [source](../../components/contracts/src/wire/codec.rs#L515).
- `drasi_contracts::wire::codec::Identity` — struct; [source](../../components/contracts/src/wire/codec.rs#L223).
- `drasi_contracts::wire::codec::Image` — struct; [source](../../components/contracts/src/wire/codec.rs#L343).
- `drasi_contracts::wire::codec::ImageKind` — enum; [source](../../components/contracts/src/wire/codec.rs#L336).
- `drasi_contracts::wire::codec::LimitedBuffer` — struct; [source](../../components/contracts/src/wire/codec.rs#L203).
- `drasi_contracts::wire::codec::Metadata` — struct; [source](../../components/contracts/src/wire/codec.rs#L282).
- `drasi_contracts::wire::codec::Operation` — enum; [source](../../components/contracts/src/wire/codec.rs#L380).
- `drasi_contracts::wire::codec::Value` — enum; [source](../../components/contracts/src/wire/codec.rs#L466).
- `drasi_contracts::wire::component_data::EnvelopeMessage` — struct; [source](../../components/contracts/src/wire/component_data.rs#L213).
- `drasi_contracts::wire::component_data::InputEnvelope` — struct; [source](../../components/contracts/src/wire/component_data.rs#L151).
- `drasi_contracts::wire::component_data::OutputEnvelope` — struct; [source](../../components/contracts/src/wire/component_data.rs#L162).
- `drasi_contracts::wire::component_data::ReactionBatching` — struct; [source](../../components/contracts/src/wire/component_data.rs#L53).
- `drasi_contracts::wire::component_data::ReactionCompletion` — enum; [source](../../components/contracts/src/wire/component_data.rs#L38).
- `drasi_contracts::wire::component_data::WakeupSource` — trait; [source](../../components/contracts/src/wire/component_data.rs#L20).
- `drasi_contracts::wire::envelope::ChangeEnvelope` — struct; [source](../../components/contracts/src/wire/envelope.rs#L336).
- `drasi_contracts::wire::envelope::ChangeEvent` — struct; [source](../../components/contracts/src/wire/envelope.rs#L297).
- `drasi_contracts::wire::envelope::ContextContribution` — struct; [source](../../components/contracts/src/wire/envelope.rs#L45).
- `drasi_contracts::wire::envelope::ContextEntry` — struct; [source](../../components/contracts/src/wire/envelope.rs#L39).
- `drasi_contracts::wire::envelope::ContextValue` — enum; [source](../../components/contracts/src/wire/envelope.rs#L28).
- `drasi_contracts::wire::envelope::ControlMessage` — struct; [source](../../components/contracts/src/wire/envelope.rs#L109).
- `drasi_contracts::wire::envelope::Lineage` — struct; [source](../../components/contracts/src/wire/envelope.rs#L223).
- `drasi_contracts::wire::envelope::ProcessingContext` — struct; [source](../../components/contracts/src/wire/envelope.rs#L87).
- `drasi_contracts::wire::envelope::SystemMetadata` — struct; [source](../../components/contracts/src/wire/envelope.rs#L134).
- `drasi_contracts::wire::graph_codec::ElementBeforeImage` — enum; [source](../../components/contracts/src/wire/graph_codec.rs#L83).
- `drasi_contracts::wire::graph_codec::GraphChangeCodec` — struct; [source](../../components/contracts/src/wire/graph_codec.rs#L131).
- `drasi_contracts::wire::graph_codec::GraphCodecError` — enum; [source](../../components/contracts/src/wire/graph_codec.rs#L55).
- `drasi_contracts::wire::graph_codec::GraphControl` — enum; [source](../../components/contracts/src/wire/graph_codec.rs#L113).
- `drasi_contracts::wire::graph_codec::GraphValidator` — struct; [source](../../components/contracts/src/wire/graph_codec.rs#L725).
- `drasi_contracts::wire::graph_codec::OrderedFuture` — struct; [source](../../components/contracts/src/wire/graph_codec.rs#L106).
- `drasi_contracts::wire::graph_codec::SourceChangeMetadata` — struct; [source](../../components/contracts/src/wire/graph_codec.rs#L119).
- `drasi_contracts::wire::graph_codec::result_change::ResultChange` — enum; [source](../../components/contracts/src/wire/graph_codec/result_change.rs#L8).
- `drasi_contracts::wire::graph_codec::result_node::ResultNodeError` — enum; [source](../../components/contracts/src/wire/graph_codec/result_node.rs#L19).
- `drasi_contracts::wire::graph_codec::result_node::ResultNodeProjector` — struct; [source](../../components/contracts/src/wire/graph_codec/result_node.rs#L78).
- `drasi_contracts::wire::graph_codec::result_node::ResultOperationMetadata` — struct; [source](../../components/contracts/src/wire/graph_codec/result_node.rs#L41).
- `drasi_contracts::wire::graph_codec::result_node::ResultProjection` — struct; [source](../../components/contracts/src/wire/graph_codec/result_node.rs#L52).
- `drasi_contracts::wire::query_codec::DecodedQueryRow` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L113).
- `drasi_contracts::wire::query_codec::ProjectionContext` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L164).
- `drasi_contracts::wire::query_codec::ProjectionOperation` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L157).
- `drasi_contracts::wire::query_codec::ProjectionScope` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L149).
- `drasi_contracts::wire::query_codec::QueryChangeCodec` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L198).
- `drasi_contracts::wire::query_codec::QueryCodecError` — enum; [source](../../components/contracts/src/wire/query_codec.rs#L55).
- `drasi_contracts::wire::query_codec::QueryInputOrigin` — enum; [source](../../components/contracts/src/wire/query_codec.rs#L83).
- `drasi_contracts::wire::query_codec::QueryOutputMetadata` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L92).
- `drasi_contracts::wire::query_codec::QueryProjection` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L128).
- `drasi_contracts::wire::query_codec::QueryRowKind` — enum; [source](../../components/contracts/src/wire/query_codec.rs#L102).
- `drasi_contracts::wire::query_codec::RecoveryPayload` — struct; [source](../../components/contracts/src/wire/query_codec.rs#L192).
- `drasi_core::evaluation::context::ChangeContext` — struct; [source](../../core/src/evaluation/context.rs#L180).
- `drasi_core::evaluation::context::ExpressionEvaluationContext` — struct; [source](../../core/src/evaluation/context.rs#L45).
- `drasi_core::evaluation::context::SideEffects` — enum; [source](../../core/src/evaluation/context.rs#L37).
- `drasi_core::evaluation::expressions::ExpressionEvaluator` — struct; [source](../../core/src/evaluation/expressions.rs#L35).
- `drasi_core::evaluation::expressions::binary::LogicalOperator` — enum; [source](../../core/src/evaluation/expressions/binary.rs#L33).
- `drasi_core::evaluation::functions::AggregatingFunction` — trait; [source](../../core/src/evaluation/functions.rs#L85).
- `drasi_core::evaluation::functions::ContextMutatorFunction` — trait; [source](../../core/src/evaluation/functions.rs#L115).
- `drasi_core::evaluation::functions::Function` — enum; [source](../../core/src/evaluation/functions.rs#L58).
- `drasi_core::evaluation::functions::FunctionRegistry` — struct; [source](../../core/src/evaluation/functions.rs#L124).
- `drasi_core::evaluation::functions::LazyScalarFunction` — trait; [source](../../core/src/evaluation/functions.rs#L75).
- `drasi_core::evaluation::functions::ScalarFunction` — trait; [source](../../core/src/evaluation/functions.rs#L65).
- `drasi_core::evaluation::functions::aggregation::Accumulator` — enum; [source](../../core/src/evaluation/functions/aggregation.rs#L63).
- `drasi_core::evaluation::functions::aggregation::RegisterAggregationFunctions` — trait; [source](../../core/src/evaluation/functions/aggregation.rs#L40).
- `drasi_core::evaluation::functions::aggregation::avg::Avg` — struct; [source](../../core/src/evaluation/functions/aggregation/avg.rs#L32).
- `drasi_core::evaluation::functions::aggregation::collect::Collect` — struct; [source](../../core/src/evaluation/functions/aggregation/collect.rs#L28).
- `drasi_core::evaluation::functions::aggregation::count::Count` — struct; [source](../../core/src/evaluation/functions/aggregation/count.rs#L29).
- `drasi_core::evaluation::functions::aggregation::extremum::Extremum` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L37).
- `drasi_core::evaluation::functions::aggregation::extremum::Max` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L291).
- `drasi_core::evaluation::functions::aggregation::extremum::Min` — struct; [source](../../core/src/evaluation/functions/aggregation/extremum.rs#L285).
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
- `drasi_core::evaluation::functions::future::RegisterFutureFunctions` — trait; [source](../../core/src/evaluation/functions/future.rs#L41).
- `drasi_core::evaluation::functions::future::awaiting::Awaiting` — struct; [source](../../core/src/evaluation/functions/future/awaiting.rs#L23).
- `drasi_core::evaluation::functions::future::future_element::FutureElement` — struct; [source](../../core/src/evaluation/functions/future/future_element.rs#L27).
- `drasi_core::evaluation::functions::future::previous_distinct_value::PreviousDistinctValue` — struct; [source](../../core/src/evaluation/functions/future/previous_distinct_value.rs#L29).
- `drasi_core::evaluation::functions::future::previous_state::PreviousCall` — struct; [source](../../core/src/evaluation/functions/future/previous_state.rs#L37).
- `drasi_core::evaluation::functions::future::previous_state::PreviousState` — struct; [source](../../core/src/evaluation/functions/future/previous_state.rs#L31).
- `drasi_core::evaluation::functions::future::previous_value::PreviousValue` — struct; [source](../../core/src/evaluation/functions/future/previous_value.rs#L29).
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
- `drasi_core::evaluation::functions::numeric::Ceil` — struct; [source](../../core/src/evaluation/functions/numeric.rs#L30).
- `drasi_core::evaluation::functions::numeric::Floor` — struct; [source](../../core/src/evaluation/functions/numeric.rs#L35).
- `drasi_core::evaluation::functions::numeric::abs::Abs` — struct; [source](../../core/src/evaluation/functions/numeric/abs.rs#L22).
- `drasi_core::evaluation::functions::numeric::numeric_round::Round` — struct; [source](../../core/src/evaluation/functions/numeric/numeric_round.rs#L26).
- `drasi_core::evaluation::functions::numeric::random::Rand` — struct; [source](../../core/src/evaluation/functions/numeric/random.rs#L23).
- `drasi_core::evaluation::functions::numeric::sign::Sign` — struct; [source](../../core/src/evaluation/functions/numeric/sign.rs#L22).
- `drasi_core::evaluation::functions::past::GetVersionByTimestamp` — struct; [source](../../core/src/evaluation/functions/past.rs#L53).
- `drasi_core::evaluation::functions::past::GetVersionsByTimeRange` — struct; [source](../../core/src/evaluation/functions/past.rs#L107).
- `drasi_core::evaluation::functions::past::RegisterPastFunctions` — trait; [source](../../core/src/evaluation/functions/past.rs#L31).
- `drasi_core::evaluation::functions::temporal_duration::between::Between` — struct; [source](../../core/src/evaluation/functions/temporal_duration/between.rs#L24).
- `drasi_core::evaluation::functions::temporal_duration::duration::DurationFunc` — struct; [source](../../core/src/evaluation/functions/temporal_duration/duration.rs#L28).
- `drasi_core::evaluation::functions::temporal_duration::in_days::InDays` — struct; [source](../../core/src/evaluation/functions/temporal_duration/in_days.rs#L25).
- `drasi_core::evaluation::functions::temporal_duration::in_months::InMonths` — struct; [source](../../core/src/evaluation/functions/temporal_duration/in_months.rs#L23).
- `drasi_core::evaluation::functions::temporal_duration::in_seconds::InSeconds` — struct; [source](../../core/src/evaluation/functions/temporal_duration/in_seconds.rs#L25).
- `drasi_core::evaluation::functions::temporal_instant::clock::Clock` — enum; [source](../../core/src/evaluation/functions/temporal_instant/clock.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::clock::ClockFunction` — struct; [source](../../core/src/evaluation/functions/temporal_instant/clock.rs#L33).
- `drasi_core::evaluation::functions::temporal_instant::clock::ClockResult` — enum; [source](../../core/src/evaluation/functions/temporal_instant/clock.rs#L25).
- `drasi_core::evaluation::functions::temporal_instant::date::Date` — struct; [source](../../core/src/evaluation/functions/temporal_instant/date.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::date_time::DateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/date_time.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::local_date_time::LocalDateTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/local_date_time.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::local_time::LocalTime` — struct; [source](../../core/src/evaluation/functions/temporal_instant/local_time.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::time::Time` — struct; [source](../../core/src/evaluation/functions/temporal_instant/time.rs#L19).
- `drasi_core::evaluation::functions::temporal_instant::truncate::Truncate` — struct; [source](../../core/src/evaluation/functions/temporal_instant/truncate.rs#L19).
- `drasi_core::evaluation::functions::text::left::Left` — struct; [source](../../core/src/evaluation/functions/text/left.rs#L21).
- `drasi_core::evaluation::functions::text::random_uuid::RandomUuid` — struct; [source](../../core/src/evaluation/functions/text/random_uuid.rs#L21).
- `drasi_core::evaluation::functions::text::replace::Replace` — struct; [source](../../core/src/evaluation/functions/text/replace.rs#L21).
- `drasi_core::evaluation::functions::text::reverse::Reverse` — struct; [source](../../core/src/evaluation/functions/text/reverse.rs#L21).
- `drasi_core::evaluation::functions::text::right::Right` — struct; [source](../../core/src/evaluation/functions/text/right.rs#L21).
- `drasi_core::evaluation::functions::text::split::Split` — struct; [source](../../core/src/evaluation/functions/text/split.rs#L21).
- `drasi_core::evaluation::functions::text::substring::Substring` — struct; [source](../../core/src/evaluation/functions/text/substring.rs#L21).
- `drasi_core::evaluation::functions::text::to_lower::ToLower` — struct; [source](../../core/src/evaluation/functions/text/to_lower.rs#L21).
- `drasi_core::evaluation::functions::text::to_string::ToString` — struct; [source](../../core/src/evaluation/functions/text/to_string.rs#L21).
- `drasi_core::evaluation::functions::text::to_string::ToStringOrNull` — struct; [source](../../core/src/evaluation/functions/text/to_string.rs#L56).
- `drasi_core::evaluation::functions::text::to_upper::ToUpper` — struct; [source](../../core/src/evaluation/functions/text/to_upper.rs#L21).
- `drasi_core::evaluation::functions::text::trim::Ltrim` — struct; [source](../../core/src/evaluation/functions/text/trim.rs#L43).
- `drasi_core::evaluation::functions::text::trim::Rtrim` — struct; [source](../../core/src/evaluation/functions/text/trim.rs#L65).
- `drasi_core::evaluation::functions::text::trim::Trim` — struct; [source](../../core/src/evaluation/functions/text/trim.rs#L21).
- `drasi_core::evaluation::functions::trigonometric::Cos` — struct; [source](../../core/src/evaluation/functions/trigonometric.rs#L24).
- `drasi_core::evaluation::functions::trigonometric::Degrees` — struct; [source](../../core/src/evaluation/functions/trigonometric.rs#L39).
- `drasi_core::evaluation::functions::trigonometric::Radians` — struct; [source](../../core/src/evaluation/functions/trigonometric.rs#L44).
- `drasi_core::evaluation::functions::trigonometric::Sin` — struct; [source](../../core/src/evaluation/functions/trigonometric.rs#L29).
- `drasi_core::evaluation::functions::trigonometric::Tan` — struct; [source](../../core/src/evaluation/functions/trigonometric.rs#L34).
- `drasi_core::evaluation::functions::trigonometric::pi::Pi` — struct; [source](../../core/src/evaluation/functions/trigonometric/pi.rs#L23).
- `drasi_core::evaluation::instant_query_clock::InstantQueryClock` — struct; [source](../../core/src/evaluation/instant_query_clock.rs#L17).
- `drasi_core::evaluation::parts::QueryPartEvaluator` — struct; [source](../../core/src/evaluation/parts.rs#L57).
- `drasi_core::graph::FutureResult` — struct; [source](../../core/src/graph.rs#L60).
- `drasi_core::graph::QueryExecutionError` — enum; [source](../../core/src/graph.rs#L65).
- `drasi_core::graph::Result` — type alias; [source](../../core/src/graph.rs#L92).
- `drasi_core::graph::group_outbox::GroupOutbox` — struct; [source](../../core/src/graph/group_outbox.rs#L10).
- `drasi_core::graph::indexes::BundleCleanup` — trait; [source](../../core/src/graph/indexes.rs#L276).
- `drasi_core::graph::indexes::BundleResource` — struct; [source](../../core/src/graph/indexes.rs#L26).
- `drasi_core::graph::indexes::InMemoryStateStore` — struct; [source](../../core/src/graph/indexes.rs#L289).
- `drasi_core::graph::indexes::IndexBundle` — struct; [source](../../core/src/graph/indexes.rs#L59).
- `drasi_core::graph::indexes::StateStore` — trait; [source](../../core/src/graph/indexes.rs#L230).
- `drasi_core::graph::indexes::StorageOwner` — struct; [source](../../core/src/graph/indexes.rs#L208).
- `drasi_core::graph::indexes::StoreInventory` — enum; [source](../../core/src/graph/indexes.rs#L216).
- `drasi_core::graph::io_scope::BlockingFailures` — struct; [source](../../core/src/graph/io_scope.rs#L194).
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
- `drasi_core::graph::scoped_index::ScopedIndex` — struct; [source](../../core/src/graph/scoped_index.rs#L37).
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
- `drasi_core::interface::QueryBuilderError` — enum; [source](../../core/src/interface.rs#L44).
- `drasi_core::interface::index_backend::CreatedIndexes` — struct; [source](../../core/src/interface/index_backend.rs#L36).
- `drasi_core::interface::index_backend::IndexBackendPlugin` — trait; [source](../../core/src/interface/index_backend.rs#L80).
- `drasi_core::interface::query_clock::QueryClock` — trait; [source](../../core/src/interface/query_clock.rs#L17).
- `drasi_core::middleware::MiddlewareContainer` — struct; [source](../../core/src/middleware.rs#L63).
- `drasi_core::middleware::MiddlewareTypeRegistry` — struct; [source](../../core/src/middleware.rs#L25).
- `drasi_core::middleware::SourceMiddlewarePipeline` — struct; [source](../../core/src/middleware.rs#L93).
- `drasi_core::middleware::SourceMiddlewarePipelineCollection` — struct; [source](../../core/src/middleware.rs#L153).
- `drasi_core::middleware::SourcePipelineKey` — enum; [source](../../core/src/middleware.rs#L147).
- `drasi_core::path_solver::MatchPathSolver` — struct; [source](../../core/src/path_solver.rs#L58).
- `drasi_core::path_solver::MatchSolveContext` — struct; [source](../../core/src/path_solver.rs#L41).
- `drasi_core::path_solver::SolutionStreamCommand` — enum; [source](../../core/src/path_solver.rs#L130).
- `drasi_core::path_solver::SolveDirection` — enum; [source](../../core/src/path_solver.rs#L53).
- `drasi_core::path_solver::solution::MatchPathSolution` — struct; [source](../../core/src/path_solver/solution.rs#L34).
- `drasi_core::path_solver::solution::SolutionSignature` — type alias; [source](../../core/src/path_solver/solution.rs#L32).
- `drasi_core::query::auto_future_queue_consumer::AutoFutureQueueConsumer` — struct; [source](../../core/src/query/auto_future_queue_consumer.rs#L27); conditional: `cfg (any (test , feature = "test-support"))`.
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
- `drasi_core_types::component_identity::ComponentId` — struct; [source](../../core-types/src/component_identity.rs#L48).
- `drasi_core_types::component_identity::ComponentIdentityError` — enum; [source](../../core-types/src/component_identity.rs#L10).
- `drasi_core_types::component_identity::ComponentName` — struct; [source](../../core-types/src/component_identity.rs#L185).
- `drasi_core_types::component_identity::StreamId` — struct; [source](../../core-types/src/component_identity.rs#L246).
- `drasi_core_types::data_value::DataExpression` — enum; [source](../../core-types/src/data_value.rs#L283).
- `drasi_core_types::data_value::DataLiteral` — enum; [source](../../core-types/src/data_value.rs#L338).
- `drasi_core_types::data_value::DataUnary` — enum; [source](../../core-types/src/data_value.rs#L315).
- `drasi_core_types::data_value::DataValue` — enum; [source](../../core-types/src/data_value.rs#L66).
- `drasi_core_types::data_value::DataValueError` — enum; [source](../../core-types/src/data_value.rs#L40).
- `drasi_core_types::evaluation::EvaluationError` — enum; [source](../../core-types/src/evaluation.rs#L21).
- `drasi_core_types::evaluation::FunctionError` — struct; [source](../../core-types/src/evaluation.rs#L85).
- `drasi_core_types::evaluation::FunctionEvaluationError` — enum; [source](../../core-types/src/evaluation.rs#L149).
- `drasi_core_types::evaluation::variable_value::ListRange` — struct; [source](../../core-types/src/evaluation/variable_value.rs#L114).
- `drasi_core_types::evaluation::variable_value::RangeBound` — enum; [source](../../core-types/src/evaluation/variable_value.rs#L129).
- `drasi_core_types::evaluation::variable_value::VariableValue` — enum; [source](../../core-types/src/evaluation/variable_value.rs#L33).
- `drasi_core_types::evaluation::variable_value::duration::Duration` — struct; [source](../../core-types/src/evaluation/variable_value/duration.rs#L19).
- `drasi_core_types::evaluation::variable_value::float::<local@231>::NumberVisitor` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L231).
- `drasi_core_types::evaluation::variable_value::float::Float` — struct; [source](../../core-types/src/evaluation/variable_value/float.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Index` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L22).
- `drasi_core_types::evaluation::variable_value::index::Type` — struct; [source](../../core-types/src/evaluation/variable_value/index.rs#L132).
- `drasi_core_types::evaluation::variable_value::index::private::Sealed` — trait; [source](../../core-types/src/evaluation/variable_value/index.rs#L125).
- `drasi_core_types::evaluation::variable_value::integer::<local@245>::NumberVisitor` — struct; [source](../../core-types/src/evaluation/variable_value/integer.rs#L245).
- `drasi_core_types::evaluation::variable_value::integer::Integer` — struct; [source](../../core-types/src/evaluation/variable_value/integer.rs#L22).
- `drasi_core_types::evaluation::variable_value::integer::N` — enum; [source](../../core-types/src/evaluation/variable_value/integer.rs#L28).
- `drasi_core_types::evaluation::variable_value::zoned_datetime::ZonedDateTime` — struct; [source](../../core-types/src/evaluation/variable_value/zoned_datetime.rs#L25).
- `drasi_core_types::evaluation::variable_value::zoned_time::ZonedTime` — struct; [source](../../core-types/src/evaluation/variable_value/zoned_time.rs#L19).
- `drasi_core_types::interface::IndexError` — enum; [source](../../core-types/src/interface.rs#L43).
- `drasi_core_types::interface::checkpoint::SourceCheckpoint` — struct; [source](../../core-types/src/interface/checkpoint.rs#L6).
- `drasi_core_types::interface::checkpoint_store::CheckpointStore` — trait; [source](../../core-types/src/interface/checkpoint_store.rs#L37).
- `drasi_core_types::interface::durability::DurabilityRequirementError` — struct; [source](../../core-types/src/interface/durability.rs#L104).
- `drasi_core_types::interface::durability::FailureMode` — enum; [source](../../core-types/src/interface/durability.rs#L15).
- `drasi_core_types::interface::durability::FailureSurvival` — enum; [source](../../core-types/src/interface/durability.rs#L24).
- `drasi_core_types::interface::durability::StorageDurability` — struct; [source](../../core-types/src/interface/durability.rs#L47).
- `drasi_core_types::interface::element_index::ElementArchiveIndex` — trait; [source](../../core-types/src/interface/element_index.rs#L111).
- `drasi_core_types::interface::element_index::ElementIndex` — trait; [source](../../core-types/src/interface/element_index.rs#L64).
- `drasi_core_types::interface::element_index::ElementResult` — type alias; [source](../../core-types/src/interface/element_index.rs#L25).
- `drasi_core_types::interface::element_index::ElementStream` — type alias; [source](../../core-types/src/interface/element_index.rs#L27).
- `drasi_core_types::interface::element_index::IndexJoin` — struct; [source](../../core-types/src/interface/element_index.rs#L30).
- `drasi_core_types::interface::element_index::IndexJoinsByLabel` — type alias; [source](../../core-types/src/interface/element_index.rs#L39).
- `drasi_core_types::interface::future_queue::FutureQueue` — trait; [source](../../core-types/src/interface/future_queue.rs#L34).
- `drasi_core_types::interface::future_queue::FutureQueueConsumer` — trait; [source](../../core-types/src/interface/future_queue.rs#L67).
- `drasi_core_types::interface::future_queue::PushType` — enum; [source](../../core-types/src/interface/future_queue.rs#L22).
- `drasi_core_types::interface::future_reference::FutureElementRef` — struct; [source](../../core-types/src/interface/future_reference.rs#L7).
- `drasi_core_types::interface::index_set::IndexSet` — struct; [source](../../core-types/src/interface/index_set.rs#L8).
- `drasi_core_types::interface::live_results_writer::LiveResultsWriter` — trait; [source](../../core-types/src/interface/live_results_writer.rs#L43).
- `drasi_core_types::interface::live_results_writer::RowMutation` — struct; [source](../../core-types/src/interface/live_results_writer.rs#L34).
- `drasi_core_types::interface::middleware_error::MiddlewareError` — enum; [source](../../core-types/src/interface/middleware_error.rs#L7).
- `drasi_core_types::interface::middleware_error::MiddlewareSetupError` — enum; [source](../../core-types/src/interface/middleware_error.rs#L25).
- `drasi_core_types::interface::outbox_writer::OutboxPageLimits` — struct; [source](../../core-types/src/interface/outbox_writer.rs#L37).
- `drasi_core_types::interface::outbox_writer::OutboxWriter` — trait; [source](../../core-types/src/interface/outbox_writer.rs#L74).
- `drasi_core_types::interface::result_index::AccumulatorIndex` — trait; [source](../../core-types/src/interface/result_index.rs#L78).
- `drasi_core_types::interface::result_index::LazySortedSetStore` — trait; [source](../../core-types/src/interface/result_index.rs#L98).
- `drasi_core_types::interface::result_index::ResultIndex` — trait; [source](../../core-types/src/interface/result_index.rs#L74).
- `drasi_core_types::interface::result_index::ResultKey` — enum; [source](../../core-types/src/interface/result_index.rs#L175).
- `drasi_core_types::interface::result_index::ResultKeyImage` — enum; [source](../../core-types/src/interface/result_index.rs#L189).
- `drasi_core_types::interface::result_index::ResultOwner` — enum; [source](../../core-types/src/interface/result_index.rs#L157).
- `drasi_core_types::interface::result_index::ResultSequence` — struct; [source](../../core-types/src/interface/result_index.rs#L124).
- `drasi_core_types::interface::result_index::ResultSequenceCounter` — trait; [source](../../core-types/src/interface/result_index.rs#L142).
- `drasi_core_types::interface::result_index::ValueAccumulator` — enum; [source](../../core-types/src/interface/result_index.rs#L28).
- `drasi_core_types::interface::session_control::NoOpSessionControl` — struct; [source](../../core-types/src/interface/session_control.rs#L41).
- `drasi_core_types::interface::session_control::SessionControl` — trait; [source](../../core-types/src/interface/session_control.rs#L21).
- `drasi_core_types::interface::session_control::SessionGuard` — struct; [source](../../core-types/src/interface/session_control.rs#L62).
- `drasi_core_types::interface::source_middleware::SourceMiddleware` — trait; [source](../../core-types/src/interface/source_middleware.rs#L23).
- `drasi_core_types::interface::source_middleware::SourceMiddlewareFactory` — trait; [source](../../core-types/src/interface/source_middleware.rs#L35).
- `drasi_core_types::models::ConversionError` — struct; [source](../../core-types/src/models.rs#L38).
- `drasi_core_types::models::QueryJoin` — struct; [source](../../core-types/src/models.rs#L57).
- `drasi_core_types::models::QueryJoinKey` — struct; [source](../../core-types/src/models.rs#L48).
- `drasi_core_types::models::SourceMiddlewareConfig` — struct; [source](../../core-types/src/models.rs#L123).
- `drasi_core_types::models::change_ordering::ChangeOrdering` — enum; [source](../../core-types/src/models/change_ordering.rs#L17).
- `drasi_core_types::models::element::EffectiveFromError` — struct; [source](../../core-types/src/models/element.rs#L94).
- `drasi_core_types::models::element::Element` — enum; [source](../../core-types/src/models/element.rs#L132).
- `drasi_core_types::models::element::ElementMetadata` — struct; [source](../../core-types/src/models/element.rs#L108).
- `drasi_core_types::models::element::ElementReference` — struct; [source](../../core-types/src/models/element.rs#L27).
- `drasi_core_types::models::element::ElementTimestamp` — type alias; [source](../../core-types/src/models/element.rs#L52).
- `drasi_core_types::models::element_value::ElementPropertyMap` — struct; [source](../../core-types/src/models/element_value.rs#L427).
- `drasi_core_types::models::element_value::ElementValue` — enum; [source](../../core-types/src/models/element_value.rs#L34).
- `drasi_core_types::models::element_value::TypedElementValue` — struct; [source](../../core-types/src/models/element_value.rs#L116).
- `drasi_core_types::models::element_value::float_image::<local@168>::Bits` — struct; [source](../../core-types/src/models/element_value.rs#L168).
- `drasi_core_types::models::element_value::float_image::<local@184>::Image` — enum; [source](../../core-types/src/models/element_value.rs#L184).
- `drasi_core_types::models::source_change::SourceChange` — enum; [source](../../core-types/src/models/source_change.rs#L24).
- `drasi_core_types::models::source_change::SourceChangeError` — enum; [source](../../core-types/src/models/source_change.rs#L64).
- `drasi_core_types::models::timestamp_range::TimestampBound` — enum; [source](../../core-types/src/models/timestamp_range.rs#L26).
- `drasi_core_types::models::timestamp_range::TimestampRange` — struct; [source](../../core-types/src/models/timestamp_range.rs#L17).
- `drasi_core_types::profiling::ProfilingMetadata` — struct; [source](../../core-types/src/profiling.rs#L22).
- `drasi_core_types::query::QueryPartEvaluationContext` — enum; [source](../../core-types/src/query.rs#L13).
- `drasi_core_types::query::QueryVariables` — type alias; [source](../../core-types/src/query.rs#L10).
- `drasi_core_types::query::match_path::MatchPath` — struct; [source](../../core-types/src/query/match_path.rs#L24).
- `drasi_core_types::query::match_path::MatchPathSlot` — struct; [source](../../core-types/src/query/match_path.rs#L166).
- `drasi_core_types::query::match_path::SlotElementSpec` — struct; [source](../../core-types/src/query/match_path.rs#L181).
- `drasi_core_types::schema::GraphNodeSchema` — struct; [source](../../core-types/src/schema.rs#L227).
- `drasi_core_types::schema::GraphRelationSchema` — struct; [source](../../core-types/src/schema.rs#L242).
- `drasi_core_types::schema::GraphSchema` — struct; [source](../../core-types/src/schema.rs#L147).
- `drasi_core_types::schema::NodeSchema` — struct; [source](../../core-types/src/schema.rs#L55).
- `drasi_core_types::schema::PropertySchema` — struct; [source](../../core-types/src/schema.rs#L104).
- `drasi_core_types::schema::PropertyType` — enum; [source](../../core-types/src/schema.rs#L129).
- `drasi_core_types::schema::RelationSchema` — struct; [source](../../core-types/src/schema.rs#L75).
- `drasi_core_types::schema::SourceSchema` — struct; [source](../../core-types/src/schema.rs#L32).
- `drasi_core_types::storage_identity::CheckpointKey` — enum; [source](../../core-types/src/storage_identity.rs#L218).
- `drasi_core_types::storage_identity::OutputPartition` — enum; [source](../../core-types/src/storage_identity.rs#L121).
- `drasi_core_types::storage_identity::StorageScope` — struct; [source](../../core-types/src/storage_identity.rs#L11).
- `drasi_core_types::storage_identity::StorePartition` — enum; [source](../../core-types/src/storage_identity.rs#L56).
- `drasi_core_types::sync::MutexExt` — trait; [source](../../core-types/src/sync.rs#L45).
- `drasi_core_types::sync::Poisoned` — struct; [source](../../core-types/src/sync.rs#L36).
- `drasi_core_types::sync::RwLockExt` — trait; [source](../../core-types/src/sync.rs#L107).
- `drasi_lib::application::bootstrap::ApplicationBootstrapProvider` — struct; [source](../../lib/src/application/bootstrap.rs#L25).
- `drasi_lib::application::bootstrap::ApplicationBootstrapProviderBuilder` — struct; [source](../../lib/src/application/bootstrap.rs#L84).
- `drasi_lib::application::constructor::ApplicationComponents` — struct; [source](../../lib/src/application/constructor.rs#L159).
- `drasi_lib::application::constructor::ApplicationConstructor` — trait; [source](../../lib/src/application/constructor.rs#L55).
- `drasi_lib::application::constructor::ApplicationContext` — struct; [source](../../lib/src/application/constructor.rs#L118).
- `drasi_lib::application::constructor::ApplicationFactory` — struct; [source](../../lib/src/application/constructor.rs#L237).
- `drasi_lib::application::constructor::SnapshotInput` — struct; [source](../../lib/src/application/constructor.rs#L97).
- `drasi_lib::application::handle::ApplicationSourceHandle` — struct; [source](../../lib/src/application/handle.rs#L27).
- `drasi_lib::application::property_builder::PropertyMapBuilder` — struct; [source](../../lib/src/application/property_builder.rs#L18).
- `drasi_lib::application::reaction::ApplicationReaction` — struct; [source](../../lib/src/application/reaction.rs#L100).
- `drasi_lib::application::reaction::ApplicationReactionError` — enum; [source](../../lib/src/application/reaction.rs#L45).
- `drasi_lib::application::reaction::Callback` — struct; [source](../../lib/src/application/reaction.rs#L87).
- `drasi_lib::application::reaction::Delivery` — enum; [source](../../lib/src/application/reaction.rs#L93).
- `drasi_lib::application::reaction::Stalled` — struct; [source](../../lib/src/application/reaction.rs#L537).
- `drasi_lib::application::reaction::StartingState` — struct; [source](../../lib/src/application/reaction.rs#L155).
- `drasi_lib::application::reaction::State` — enum; [source](../../lib/src/application/reaction.rs#L80).
- `drasi_lib::application::reaction::UnreadApplication` — struct; [source](../../lib/src/application/reaction.rs#L516).
- `drasi_lib::application::reaction::starting_state::FreshRead` — struct; [source](../../lib/src/application/reaction/starting_state.rs#L22).
- `drasi_lib::application::source::ApplicationSource` — struct; [source](../../lib/src/application/source.rs#L21).
- `drasi_lib::application::source::ChannelInput` — struct; [source](../../lib/src/application/source.rs#L46).
- `drasi_lib::application::source::Input` — enum; [source](../../lib/src/application/source.rs#L41).
- `drasi_lib::builder::DefinitionSource` — enum; [source](../../lib/src/builder.rs#L231).
- `drasi_lib::builder::DrasiLibBuilder` — struct; [source](../../lib/src/builder.rs#L108).
- `drasi_lib::builder::Query` — struct; [source](../../lib/src/builder.rs#L1283).
- `drasi_lib::builder::RuntimeSettings` — struct; [source](../../lib/src/builder.rs#L1215).
- `drasi_lib::builder::entries::Added` — type alias; [source](../../lib/src/builder/entries.rs#L13).
- `drasi_lib::builder::plugins::PluginParts` — struct; [source](../../lib/src/builder/plugins.rs#L54).
- `drasi_lib::builder::plugins::PluginSet` — trait; [source](../../lib/src/builder/plugins.rs#L8).
- `drasi_lib::component_events::ComponentEvent` — struct; [source](../../lib/src/component_events.rs#L139).
- `drasi_lib::component_events::ComponentEventBroadcastReceiver` — type alias; [source](../../lib/src/component_events.rs#L165).
- `drasi_lib::component_events::ComponentEventBroadcastSender` — type alias; [source](../../lib/src/component_events.rs#L163).
- `drasi_lib::component_events::ComponentStatus` — enum; [source](../../lib/src/component_events.rs#L12).
- `drasi_lib::component_graph::graph::ComponentGraphView` — struct; [source](../../lib/src/component_graph/graph.rs#L26).
- `drasi_lib::component_graph::node::ComponentNode` — struct; [source](../../lib/src/component_graph/node.rs#L74).
- `drasi_lib::component_graph::node::GraphEdge` — struct; [source](../../lib/src/component_graph/node.rs#L117).
- `drasi_lib::component_graph::node::GraphSnapshot` — struct; [source](../../lib/src/component_graph/node.rs#L103).
- `drasi_lib::component_graph::node::RelationshipKind` — enum; [source](../../lib/src/component_graph/node.rs#L26).
- `drasi_lib::config::continuous_model::AssignedContinuousModelConfig` — enum; [source](../../lib/src/config/continuous_model.rs#L72).
- `drasi_lib::config::continuous_model::ContinuousModelConfig` — enum; [source](../../lib/src/config/continuous_model.rs#L16).
- `drasi_lib::config::continuous_model::ContinuousModelEntry` — struct; [source](../../lib/src/config/continuous_model.rs#L31).
- `drasi_lib::config::continuous_model::ContinuousModelRuntime` — struct; [source](../../lib/src/config/continuous_model.rs#L136).
- `drasi_lib::config::input::<local@171>::Input` — enum; [source](../../lib/src/config/input.rs#L171).
- `drasi_lib::config::input::ExpandedInput` — struct; [source](../../lib/src/config/input.rs#L122).
- `drasi_lib::config::input::QueryInputConfig` — struct; [source](../../lib/src/config/input.rs#L9).
- `drasi_lib::config::recovery::RecoveryPolicy` — enum; [source](../../lib/src/config/recovery.rs#L23).
- `drasi_lib::config::runtime::ComponentListEntry` — struct; [source](../../lib/src/config/runtime.rs#L23).
- `drasi_lib::config::runtime::ReactionRuntime` — struct; [source](../../lib/src/config/runtime.rs#L88).
- `drasi_lib::config::runtime::RuntimeConfig` — struct; [source](../../lib/src/config/runtime.rs#L145).
- `drasi_lib::config::runtime::SourceRuntime` — struct; [source](../../lib/src/config/runtime.rs#L34).
- `drasi_lib::config::schema::AssignedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L424).
- `drasi_lib::config::schema::DrasiLibConfig` — struct; [source](../../lib/src/config/schema.rs#L80).
- `drasi_lib::config::schema::QueryConfig` — struct; [source](../../lib/src/config/schema.rs#L283).
- `drasi_lib::config::schema::QueryLanguage` — enum; [source](../../lib/src/config/schema.rs#L28).
- `drasi_lib::config::schema::QuerySettings` — struct; [source](../../lib/src/config/schema.rs#L442).
- `drasi_lib::config::schema::ResolvedQueryConfig` — struct; [source](../../lib/src/config/schema.rs#L451).
- `drasi_lib::config::snapshot::ComponentConfigurationUnavailable` — struct; [source](../../lib/src/config/snapshot.rs#L39).
- `drasi_lib::config::snapshot::ConfigurationSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L51).
- `drasi_lib::config::snapshot::ContinuousModelSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L112).
- `drasi_lib::config::snapshot::ReactionSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L140).
- `drasi_lib::config::snapshot::SourceSnapshot` — struct; [source](../../lib/src/config/snapshot.rs#L90).
- `drasi_lib::definition::compatibility::CheckContext` — struct; [source](../../lib/src/definition/compatibility.rs#L42).
- `drasi_lib::definition::compatibility::CheckPoint` — enum; [source](../../lib/src/definition/compatibility.rs#L309).
- `drasi_lib::definition::compatibility::Declarations` — struct; [source](../../lib/src/definition/compatibility.rs#L64).
- `drasi_lib::definition::compatibility::Known` — struct; [source](../../lib/src/definition/compatibility.rs#L330).
- `drasi_lib::definition::compatibility::Matcher` — struct; [source](../../lib/src/definition/compatibility.rs#L356).
- `drasi_lib::definition::compatibility::Scope` — enum; [source](../../lib/src/definition/compatibility.rs#L318).
- `drasi_lib::definition::compatibility::host::HostFacts` — struct; [source](../../lib/src/definition/compatibility/host.rs#L16).
- `drasi_lib::definition::compile::Allocation` — enum; [source](../../lib/src/definition/compile.rs#L800).
- `drasi_lib::definition::compile::CompileContext` — struct; [source](../../lib/src/definition/compile.rs#L109).
- `drasi_lib::definition::compile::Compiler` — struct; [source](../../lib/src/definition/compile.rs#L737).
- `drasi_lib::definition::compile::Kept` — struct; [source](../../lib/src/definition/compile.rs#L312).
- `drasi_lib::definition::compile::Member` — struct; [source](../../lib/src/definition/compile.rs#L668).
- `drasi_lib::definition::compile::Mode` — enum; [source](../../lib/src/definition/compile.rs#L274).
- `drasi_lib::definition::compile::Store` — struct; [source](../../lib/src/definition/compile.rs#L660).
- `drasi_lib::definition::compile::inputs::Channel` — struct; [source](../../lib/src/definition/compile/inputs.rs#L75).
- `drasi_lib::definition::compile::inputs::ChannelKey` — type alias; [source](../../lib/src/definition/compile/inputs.rs#L72).
- `drasi_lib::definition::compile::inputs::Input` — struct; [source](../../lib/src/definition/compile/inputs.rs#L28).
- `drasi_lib::definition::compile::inputs::InputFacts` — struct; [source](../../lib/src/definition/compile/inputs.rs#L49).
- `drasi_lib::definition::compile::inputs::Journal` — struct; [source](../../lib/src/definition/compile/inputs.rs#L1685).
- `drasi_lib::definition::compile::isolation::Bridge` — struct; [source](../../lib/src/definition/compile/isolation.rs#L54).
- `drasi_lib::definition::compile::isolation::Crossing` — struct; [source](../../lib/src/definition/compile/isolation.rs#L67).
- `drasi_lib::definition::compile::predictable::<local@314>::State` — struct; [source](../../lib/src/definition/compile/predictable.rs#L314).
- `drasi_lib::definition::compile::predictable::Derivation` — struct; [source](../../lib/src/definition/compile/predictable.rs#L184).
- `drasi_lib::definition::compile::predictable::IdFacts` — struct; [source](../../lib/src/definition/compile/predictable.rs#L36).
- `drasi_lib::definition::compile::providers::Declared` — struct; [source](../../lib/src/definition/compile/providers.rs#L23).
- `drasi_lib::definition::compile::settings::View` — struct; [source](../../lib/src/definition/compile/settings.rs#L18).
- `drasi_lib::definition::compile::slots::Binding` — enum; [source](../../lib/src/definition/compile/slots.rs#L32).
- `drasi_lib::definition::compile::values::<local@505>::Found` — struct; [source](../../lib/src/definition/compile/values.rs#L505).
- `drasi_lib::definition::compile::values::At` — struct; [source](../../lib/src/definition/compile/values.rs#L65).
- `drasi_lib::definition::compile::values::CheckedValues` — struct; [source](../../lib/src/definition/compile/values.rs#L488).
- `drasi_lib::definition::compile::values::ConfigSite` — struct; [source](../../lib/src/definition/compile/values.rs#L55).
- `drasi_lib::definition::compile::values::Found` — struct; [source](../../lib/src/definition/compile/values.rs#L598).
- `drasi_lib::definition::compile::values::ResolvedReference` — struct; [source](../../lib/src/definition/compile/values.rs#L481).
- `drasi_lib::definition::compile::values::Scope` — struct; [source](../../lib/src/definition/compile/values.rs#L35).
- `drasi_lib::definition::error::DefinitionError` — struct; [source](../../lib/src/definition/error.rs#L71).
- `drasi_lib::definition::error::DefinitionIssue` — struct; [source](../../lib/src/definition/error.rs#L8).
- `drasi_lib::definition::error::Location` — struct; [source](../../lib/src/definition/error.rs#L112).
- `drasi_lib::definition::export::ExportOptions` — struct; [source](../../lib/src/definition/export.rs#L47).
- `drasi_lib::definition::export::ExportRefused` — struct; [source](../../lib/src/definition/export.rs#L80).
- `drasi_lib::definition::export::Exporter` — struct; [source](../../lib/src/definition/export.rs#L180).
- `drasi_lib::definition::export::Incoming` — struct; [source](../../lib/src/definition/export.rs#L222).
- `drasi_lib::definition::export::Values` — struct; [source](../../lib/src/definition/export.rs#L1462).
- `drasi_lib::definition::load::GraphDefinitionExt` — trait; [source](../../lib/src/definition/load.rs#L15).
- `drasi_lib::definition::load::LoadOptions` — struct; [source](../../lib/src/definition/load.rs#L103).
- `drasi_lib::definition::registry::ProviderDeclare` — struct; [source](../../lib/src/definition/registry.rs#L47).
- `drasi_lib::definition::registry::ProviderDescriptor` — struct; [source](../../lib/src/definition/registry.rs#L17).
- `drasi_lib::definition::registry::ProviderRegistry` — struct; [source](../../lib/src/definition/registry.rs#L115).
- `drasi_lib::definition::settings::Settings` — struct; [source](../../lib/src/definition/settings.rs#L21).
- `drasi_lib::error::ComponentNotFoundError` — struct; [source](../../lib/src/error.rs#L135).
- `drasi_lib::error::DependencyStoppedError` — struct; [source](../../lib/src/error.rs#L155).
- `drasi_lib::error::DrasiError` — enum; [source](../../lib/src/error.rs#L168).
- `drasi_lib::error::OperationSubject` — enum; [source](../../lib/src/error.rs#L87).
- `drasi_lib::error::PartialStartError` — struct; [source](../../lib/src/error.rs#L118).
- `drasi_lib::error::Result` — type alias; [source](../../lib/src/error.rs#L415).
- `drasi_lib::error::RetainedError` — struct; [source](../../lib/src/error.rs#L418).
- `drasi_lib::graph::bootstrap::RereadCheck` — type alias; [source](../../lib/src/graph/bootstrap.rs#L77).
- `drasi_lib::graph::bootstrap::component::BootstrapProviderComponent` — struct; [source](../../lib/src/graph/bootstrap/component.rs#L262).
- `drasi_lib::graph::bootstrap::component::BootstrapProviderFactory` — type alias; [source](../../lib/src/graph/bootstrap/component.rs#L8).
- `drasi_lib::graph::bootstrap::component::ProviderScan` — struct; [source](../../lib/src/graph/bootstrap/component.rs#L13).
- `drasi_lib::graph::bootstrap::component::ProviderServer` — struct; [source](../../lib/src/graph/bootstrap/component.rs#L46).
- `drasi_lib::graph::bootstrap::component::ProviderState` — enum; [source](../../lib/src/graph/bootstrap/component.rs#L37).
- `drasi_lib::graph::bootstrap::composite::CompositeBootstrapProvider` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L193).
- `drasi_lib::graph::bootstrap::composite::Control` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L188).
- `drasi_lib::graph::bootstrap::composite::Cursor` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L540).
- `drasi_lib::graph::bootstrap::composite::Lifecycle` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L181).
- `drasi_lib::graph::bootstrap::composite::Member` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L42).
- `drasi_lib::graph::bootstrap::composite::MemberState` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L48).
- `drasi_lib::graph::bootstrap::composite::NamespacedState` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L125).
- `drasi_lib::graph::bootstrap::composite::Operation` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L169).
- `drasi_lib::graph::bootstrap::composite::Retirement` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L789).
- `drasi_lib::graph::bootstrap::composite::Run` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L150).
- `drasi_lib::graph::bootstrap::composite::SnapshotStream` — type alias; [source](../../lib/src/graph/bootstrap/composite.rs#L40).
- `drasi_lib::graph::bootstrap::composite::StateRecord` — struct; [source](../../lib/src/graph/bootstrap/composite.rs#L55).
- `drasi_lib::graph::bootstrap::composite::StateScope` — enum; [source](../../lib/src/graph/bootstrap/composite.rs#L110).
- `drasi_lib::graph::bootstrap::handover::Collected` — struct; [source](../../lib/src/graph/bootstrap/handover.rs#L73).
- `drasi_lib::graph::bootstrap::handover::Handover` — enum; [source](../../lib/src/graph/bootstrap/handover.rs#L8).
- `drasi_lib::graph::bootstrap::handover::Handovers` — type alias; [source](../../lib/src/graph/bootstrap/handover.rs#L18).
- `drasi_lib::graph::bootstrap::handover::Prepared` — struct; [source](../../lib/src/graph/bootstrap/handover.rs#L81).
- `drasi_lib::graph::bootstrap::handover::ProducerState` — struct; [source](../../lib/src/graph/bootstrap/handover.rs#L20).
- `drasi_lib::graph::bootstrap::handover::SavedSessions` — struct; [source](../../lib/src/graph/bootstrap/handover.rs#L28).
- `drasi_lib::graph::bootstrap::output::Handover` — struct; [source](../../lib/src/graph/bootstrap/output.rs#L28).
- `drasi_lib::graph::bootstrap::output::OutputBootstrapProvider` — struct; [source](../../lib/src/graph/bootstrap/output.rs#L42).
- `drasi_lib::graph::bootstrap::output::OutputOwner` — struct; [source](../../lib/src/graph/bootstrap/output.rs#L20).
- `drasi_lib::graph::bootstrap::output::Prepared` — struct; [source](../../lib/src/graph/bootstrap/output.rs#L35).
- `drasi_lib::graph::bootstrap::ports::BindingReceiver` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L52).
- `drasi_lib::graph::bootstrap::ports::BootstrapInputEdge` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L25).
- `drasi_lib::graph::bootstrap::ports::BootstrapOutputEdge` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L37).
- `drasi_lib::graph::bootstrap::ports::BootstrapPorts` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L167).
- `drasi_lib::graph::bootstrap::ports::BoundInput` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L123).
- `drasi_lib::graph::bootstrap::ports::BoundOutput` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L134).
- `drasi_lib::graph::bootstrap::ports::ReadLifetime` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L88).
- `drasi_lib::graph::bootstrap::ports::ReadProgress` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L46).
- `drasi_lib::graph::bootstrap::ports::SharedReceiver` — type alias; [source](../../lib/src/graph/bootstrap/ports.rs#L56).
- `drasi_lib::graph::bootstrap::ports::StateDelivery` — enum; [source](../../lib/src/graph/bootstrap/ports.rs#L145).
- `drasi_lib::graph::bootstrap::ports::Table` — struct; [source](../../lib/src/graph/bootstrap/ports.rs#L154).
- `drasi_lib::graph::bootstrap::provider::PipeBootstrapProvider` — struct; [source](../../lib/src/graph/bootstrap/provider.rs#L8).
- `drasi_lib::graph::bootstrap::relay::BootstrapHandover` — type alias; [source](../../lib/src/graph/bootstrap/relay.rs#L8).
- `drasi_lib::graph::bootstrap::relay::BootstrapRelay` — struct; [source](../../lib/src/graph/bootstrap/relay.rs#L14).
- `drasi_lib::graph::bootstrap::reply::BootstrapReply` — struct; [source](../../lib/src/graph/bootstrap/reply.rs#L8).
- `drasi_lib::graph::bootstrap::reply::ReplyStateSink` — struct; [source](../../lib/src/graph/bootstrap/reply.rs#L19).
- `drasi_lib::graph::bootstrap::serve::SessionState` — struct; [source](../../lib/src/graph/bootstrap/serve.rs#L8).
- `drasi_lib::graph::bootstrap::session::BootstrapSessionItem` — enum; [source](../../lib/src/graph/bootstrap/session.rs#L8).
- `drasi_lib::graph::bootstrap::session::BootstrapSessionReader` — struct; [source](../../lib/src/graph/bootstrap/session.rs#L62).
- `drasi_lib::graph::bootstrap::session::BootstrapStateIntent` — struct; [source](../../lib/src/graph/bootstrap/session.rs#L22).
- `drasi_lib::graph::bootstrap::snapshot_server::BootstrapSnapshotServer` — struct; [source](../../lib/src/graph/bootstrap/snapshot_server.rs#L23).
- `drasi_lib::graph::bootstrap::window::Held` — struct; [source](../../lib/src/graph/bootstrap/window.rs#L37).
- `drasi_lib::graph::bootstrap::window::Phase` — enum; [source](../../lib/src/graph/bootstrap/window.rs#L21).
- `drasi_lib::graph::bootstrap::window::Receiver` — struct; [source](../../lib/src/graph/bootstrap/window.rs#L240).
- `drasi_lib::graph::bootstrap::window::Sender` — struct; [source](../../lib/src/graph/bootstrap/window.rs#L210).
- `drasi_lib::graph::bootstrap::window::Window` — struct; [source](../../lib/src/graph/bootstrap/window.rs#L44).
- `drasi_lib::graph::bootstrap::window::WindowGap` — struct; [source](../../lib/src/graph/bootstrap/window.rs#L29).
- `drasi_lib::graph::component::contract::BootstrapProvider` — trait; [source](../../lib/src/graph/component/contract.rs#L269).
- `drasi_lib::graph::component::contract::Component` — trait; [source](../../lib/src/graph/component/contract.rs#L41).
- `drasi_lib::graph::component::contract::ComponentManagement` — trait; [source](../../lib/src/graph/component/contract.rs#L199).
- `drasi_lib::graph::component::contract::ComponentUpdateDirective` — struct; [source](../../lib/src/graph/component/contract.rs#L30).
- `drasi_lib::graph::component::contract::ContinuousModel` — trait; [source](../../lib/src/graph/component/contract.rs#L301).
- `drasi_lib::graph::component::contract::LiveAnswer` — enum; [source](../../lib/src/graph/component/contract.rs#L248).
- `drasi_lib::graph::component::contract::LiveAssessor` — trait; [source](../../lib/src/graph/component/contract.rs#L234).
- `drasi_lib::graph::component::contract::ObserverDelivery` — trait; [source](../../lib/src/graph/component/contract.rs#L436).
- `drasi_lib::graph::component::contract::Reaction` — trait; [source](../../lib/src/graph/component/contract.rs#L371).
- `drasi_lib::graph::component::contract::Service` — trait; [source](../../lib/src/graph/component/contract.rs#L261).
- `drasi_lib::graph::component::contract::Source` — trait; [source](../../lib/src/graph/component/contract.rs#L275).
- `drasi_lib::graph::component::contract::WorkerFailures` — trait; [source](../../lib/src/graph/component/contract.rs#L422).
- `drasi_lib::graph::component::hooks::ApplyContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L106).
- `drasi_lib::graph::component::hooks::DisposeContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L96).
- `drasi_lib::graph::component::hooks::InitializeContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L53).
- `drasi_lib::graph::component::hooks::PauseContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L74).
- `drasi_lib::graph::component::hooks::ResumeContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L81).
- `drasi_lib::graph::component::hooks::StartContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L60).
- `drasi_lib::graph::component::hooks::StopContext` — struct; [source](../../lib/src/graph/component/hooks.rs#L88).
- `drasi_lib::graph::component::lifecycle::ActivationCoupling` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L886).
- `drasi_lib::graph::component::lifecycle::BindingState` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L145).
- `drasi_lib::graph::component::lifecycle::BootstrapWindowLimits` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L900).
- `drasi_lib::graph::component::lifecycle::ComponentFailure` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L490).
- `drasi_lib::graph::component::lifecycle::ComponentGeneration` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L111).
- `drasi_lib::graph::component::lifecycle::ComponentHealth` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L137).
- `drasi_lib::graph::component::lifecycle::ComponentInterrupted` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L212).
- `drasi_lib::graph::component::lifecycle::ComponentLifecycle` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L126).
- `drasi_lib::graph::component::lifecycle::ComponentOperationError` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L255).
- `drasi_lib::graph::component::lifecycle::ComponentPanic` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L181).
- `drasi_lib::graph::component::lifecycle::ComponentUnwind` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L201).
- `drasi_lib::graph::component::lifecycle::CreationOutcome` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L687).
- `drasi_lib::graph::component::lifecycle::DataAvailability` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L154).
- `drasi_lib::graph::component::lifecycle::DependencyWait` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L529).
- `drasi_lib::graph::component::lifecycle::DeploymentReport` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L698).
- `drasi_lib::graph::component::lifecycle::FailureDisposition` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L175).
- `drasi_lib::graph::component::lifecycle::FailurePhase` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L163).
- `drasi_lib::graph::component::lifecycle::ForceCancellationReport` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L738).
- `drasi_lib::graph::component::lifecycle::ForceCancellationResourceUnavailable` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L755).
- `drasi_lib::graph::component::lifecycle::ForceCancellationScopeError` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L748).
- `drasi_lib::graph::component::lifecycle::GraphRevision` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L106).
- `drasi_lib::graph::component::lifecycle::GraphSelection` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L1004).
- `drasi_lib::graph::component::lifecycle::HealthObservation` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L996).
- `drasi_lib::graph::component::lifecycle::LifecyclePolicy` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L985).
- `drasi_lib::graph::component::lifecycle::LifecycleReportError` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L761).
- `drasi_lib::graph::component::lifecycle::LifecycleTimeoutError` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L32).
- `drasi_lib::graph::component::lifecycle::ObservedComponent` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L580).
- `drasi_lib::graph::component::lifecycle::ObservedGraph` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L827).
- `drasi_lib::graph::component::lifecycle::ObservedRelationship` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L670).
- `drasi_lib::graph::component::lifecycle::ObservedResource` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L877).
- `drasi_lib::graph::component::lifecycle::OperationDeadline` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L49).
- `drasi_lib::graph::component::lifecycle::OperationEpoch` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L114).
- `drasi_lib::graph::component::lifecycle::OperationSummary` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L680).
- `drasi_lib::graph::component::lifecycle::RealizationState` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L117).
- `drasi_lib::graph::component::lifecycle::RelationshipPolicy` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L919).
- `drasi_lib::graph::component::lifecycle::RelationshipProducer` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L839).
- `drasi_lib::graph::component::lifecycle::RemovalPolicy` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L892).
- `drasi_lib::graph::component::lifecycle::ResourceRealization` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L869).
- `drasi_lib::graph::component::lifecycle::ResourceUnwind` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L224).
- `drasi_lib::graph::component::lifecycle::StartOutcome` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L706).
- `drasi_lib::graph::component::lifecycle::StartReport` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L716).
- `drasi_lib::graph::component::lifecycle::StartupSupersededError` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L43).
- `drasi_lib::graph::component::lifecycle::StopOutcome` — enum; [source](../../lib/src/graph/component/lifecycle.rs#L723).
- `drasi_lib::graph::component::lifecycle::StopReport` — struct; [source](../../lib/src/graph/component/lifecycle.rs#L731).
- `drasi_lib::graph::component::owned_state::OwnedStateInventory` — trait; [source](../../lib/src/graph/component/owned_state.rs#L27).
- `drasi_lib::graph::component::owned_state::OwnedStateReach` — struct; [source](../../lib/src/graph/component/owned_state.rs#L14).
- `drasi_lib::graph::component::state::Backend` — enum; [source](../../lib/src/graph/component/state.rs#L174).
- `drasi_lib::graph::component::state::ComponentState` — struct; [source](../../lib/src/graph/component/state.rs#L182).
- `drasi_lib::graph::component::state::Directory` — struct; [source](../../lib/src/graph/component/state.rs#L34).
- `drasi_lib::graph::component::transaction::StepElements` — struct; [source](../../lib/src/graph/component/transaction.rs#L241).
- `drasi_lib::graph::component::transaction::TransactionContext` — struct; [source](../../lib/src/graph/component/transaction.rs#L68).
- `drasi_lib::graph::continuous_models::middleware::MiddlewareModel` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L341).
- `drasi_lib::graph::continuous_models::middleware::MiddlewareModelDefinition` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L65).
- `drasi_lib::graph::continuous_models::middleware::MiddlewareModelFactory` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L795).
- `drasi_lib::graph::continuous_models::middleware::MiddlewareSettings` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L137).
- `drasi_lib::graph::continuous_models::middleware::PendingWakeup` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L275).
- `drasi_lib::graph::continuous_models::middleware::ProcessingGuard` — struct; [source](../../lib/src/graph/continuous_models/middleware.rs#L258).
- `drasi_lib::graph::continuous_models::middleware_recovery::Configuration` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L67).
- `drasi_lib::graph::continuous_models::middleware_recovery::DurableMiddlewareOptions` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L48).
- `drasi_lib::graph::continuous_models::middleware_recovery::InputReceipt` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L75).
- `drasi_lib::graph::continuous_models::middleware_recovery::JournalRecord` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L137).
- `drasi_lib::graph::continuous_models::middleware_recovery::MiddlewareRecoveryError` — enum; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L57).
- `drasi_lib::graph::continuous_models::middleware_recovery::Recovered` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L151).
- `drasi_lib::graph::continuous_models::middleware_recovery::RetainedOutput` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L145).
- `drasi_lib::graph::continuous_models::middleware_recovery::TransformOperationError` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L179).
- `drasi_lib::graph::continuous_models::middleware_recovery::TransformStore` — struct; [source](../../lib/src/graph/continuous_models/middleware_recovery.rs#L162).
- `drasi_lib::graph::continuous_models::time_merge::Buffered` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L114).
- `drasi_lib::graph::continuous_models::time_merge::Key` — type alias; [source](../../lib/src/graph/continuous_models/time_merge.rs#L110).
- `drasi_lib::graph::continuous_models::time_merge::LateEventPolicy` — enum; [source](../../lib/src/graph/continuous_models/time_merge.rs#L34).
- `drasi_lib::graph::continuous_models::time_merge::MergeWakeup` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L164).
- `drasi_lib::graph::continuous_models::time_merge::MutationGuard` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L702).
- `drasi_lib::graph::continuous_models::time_merge::Pending` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L131).
- `drasi_lib::graph::continuous_models::time_merge::Schedule` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L158).
- `drasi_lib::graph::continuous_models::time_merge::SourceState` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L121).
- `drasi_lib::graph::continuous_models::time_merge::SourceTimeMergeDefinition` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L47).
- `drasi_lib::graph::continuous_models::time_merge::SourceTimeMergeError` — enum; [source](../../lib/src/graph/continuous_models/time_merge.rs#L72).
- `drasi_lib::graph::continuous_models::time_merge::SourceTimeMergeModel` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L187).
- `drasi_lib::graph::continuous_models::time_merge::SourceTimeMergeSnapshot` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L95).
- `drasi_lib::graph::continuous_models::time_merge::State` — struct; [source](../../lib/src/graph/continuous_models/time_merge.rs#L137).
- `drasi_lib::graph::continuous_models::time_merge::factory::LatePolicy` — enum; [source](../../lib/src/graph/continuous_models/time_merge/factory.rs#L9).
- `drasi_lib::graph::continuous_models::time_merge::factory::Settings` — struct; [source](../../lib/src/graph/continuous_models/time_merge/factory.rs#L40).
- `drasi_lib::graph::continuous_models::time_merge::factory::SourceTimeMergeFactory` — struct; [source](../../lib/src/graph/continuous_models/time_merge/factory.rs#L147).
- `drasi_lib::graph::continuous_models::time_merge::recovery::Saved` — struct; [source](../../lib/src/graph/continuous_models/time_merge/recovery.rs#L9).
- `drasi_lib::graph::continuous_models::time_merge::storage::IndexConstruction` — type alias; [source](../../lib/src/graph/continuous_models/time_merge/storage.rs#L8).
- `drasi_lib::graph::continuous_models::time_merge::storage::SourceTimeMergeStorage` — struct; [source](../../lib/src/graph/continuous_models/time_merge/storage.rs#L37).
- `drasi_lib::graph::continuous_models::time_merge::storage::SourceTimeMergeStorageLease` — struct; [source](../../lib/src/graph/continuous_models/time_merge/storage.rs#L29).
- `drasi_lib::graph::continuous_models::time_merge::storage::StorageState` — struct; [source](../../lib/src/graph/continuous_models/time_merge/storage.rs#L11).
- `drasi_lib::graph::continuous_models::transaction::<local@1419>::Configuration` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L1419).
- `drasi_lib::graph::continuous_models::transaction::LinearTransaction` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L560).
- `drasi_lib::graph::continuous_models::transaction::Prepared` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L398).
- `drasi_lib::graph::continuous_models::transaction::RunGuard` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L543).
- `drasi_lib::graph::continuous_models::transaction::Step` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L390).
- `drasi_lib::graph::continuous_models::transaction::StoredStep` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L201).
- `drasi_lib::graph::continuous_models::transaction::TransactionModel` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L964).
- `drasi_lib::graph::continuous_models::transaction::TransactionModelDefinition` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L159).
- `drasi_lib::graph::continuous_models::transaction::TransactionModelFactory` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L1101).
- `drasi_lib::graph::continuous_models::transaction::TransactionSettings` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L216).
- `drasi_lib::graph::continuous_models::transaction::TransactionStepDefinition` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L60).
- `drasi_lib::graph::continuous_models::transaction::TransactionWakeup` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L512).
- `drasi_lib::graph::continuous_models::transaction::TransactionalContinuousModel` — trait; [source](../../lib/src/graph/continuous_models/transaction.rs#L37).
- `drasi_lib::graph::continuous_models::transaction::TransactionalContinuousModelFactory` — trait; [source](../../lib/src/graph/continuous_models/transaction.rs#L72).
- `drasi_lib::graph::continuous_models::transaction::TransactionalContinuousModelRegistry` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L84).
- `drasi_lib::graph::continuous_models::transaction::TransactionalContinuousModelRegistryResource` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L155).
- `drasi_lib::graph::continuous_models::transaction::TransactionalMiddlewareFactory` — struct; [source](../../lib/src/graph/continuous_models/transaction.rs#L1401).
- `drasi_lib::graph::control::ComponentControl` — struct; [source](../../lib/src/graph/control.rs#L170).
- `drasi_lib::graph::control::ControlDirection` — enum; [source](../../lib/src/graph/control.rs#L55).
- `drasi_lib::graph::control::ControlError` — enum; [source](../../lib/src/graph/control.rs#L104).
- `drasi_lib::graph::control::ControlHandler` — trait; [source](../../lib/src/graph/control.rs#L368).
- `drasi_lib::graph::control::ControlNotification` — enum; [source](../../lib/src/graph/control.rs#L62).
- `drasi_lib::graph::control::ControlPlane` — struct; [source](../../lib/src/graph/control.rs#L486).
- `drasi_lib::graph::control::ControlTopologyCommit` — struct; [source](../../lib/src/graph/control.rs#L497).
- `drasi_lib::graph::control::Endpoint` — struct; [source](../../lib/src/graph/control.rs#L381).
- `drasi_lib::graph::control::InvalidPayloadCause` — struct; [source](../../lib/src/graph/control.rs#L139).
- `drasi_lib::graph::control::PayloadBudget` — struct; [source](../../lib/src/graph/control.rs#L974).
- `drasi_lib::graph::control::PeerMessage` — struct; [source](../../lib/src/graph/control.rs#L84).
- `drasi_lib::graph::control::ReadinessObserver` — type alias; [source](../../lib/src/graph/control.rs#L495).
- `drasi_lib::graph::control::State` — struct; [source](../../lib/src/graph/control.rs#L388).
- `drasi_lib::graph::control::Target` — enum; [source](../../lib/src/graph/control.rs#L396).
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
- `drasi_lib::graph::engine::Graph` — struct; [source](../../lib/src/graph/engine.rs#L122).
- `drasi_lib::graph::engine::addition::ComponentAddition` — struct; [source](../../lib/src/graph/engine/addition.rs#L260).
- `drasi_lib::graph::engine::addition::ComponentHandle` — struct; [source](../../lib/src/graph/engine/addition.rs#L367).
- `drasi_lib::graph::engine::addition::RejectedAddition` — struct; [source](../../lib/src/graph/engine/addition.rs#L24).
- `drasi_lib::graph::engine::addition::RejectedResources` — struct; [source](../../lib/src/graph/engine/addition.rs#L114).
- `drasi_lib::graph::engine::builder::GraphBuilder` — struct; [source](../../lib/src/graph/engine/builder.rs#L19).
- `drasi_lib::graph::engine::configuration::CapturedComponentConfiguration` — enum; [source](../../lib/src/graph/engine/configuration.rs#L17).
- `drasi_lib::graph::engine::configuration::GraphConfigurationSnapshot` — struct; [source](../../lib/src/graph/engine/configuration.rs#L33).
- `drasi_lib::graph::engine::control::GraphControl` — struct; [source](../../lib/src/graph/engine/control.rs#L19).
- `drasi_lib::graph::engine::controller::command::Command` — enum; [source](../../lib/src/graph/engine/controller/command.rs#L19).
- `drasi_lib::graph::engine::controller::command::CommandReceiver` — struct; [source](../../lib/src/graph/engine/controller/command.rs#L301).
- `drasi_lib::graph::engine::controller::command::CommandSender` — struct; [source](../../lib/src/graph/engine/controller/command.rs#L290).
- `drasi_lib::graph::engine::controller::command::ContextualCommand` — struct; [source](../../lib/src/graph/engine/controller/command.rs#L296).
- `drasi_lib::graph::engine::controller::handle_requests::HandleRequest` — enum; [source](../../lib/src/graph/engine/controller/handle_requests.rs#L19).
- `drasi_lib::graph::engine::controller::handle_requests::PendingHandleRequest` — struct; [source](../../lib/src/graph/engine/controller/handle_requests.rs#L318).
- `drasi_lib::graph::engine::controller::instance::Instance` — struct; [source](../../lib/src/graph/engine/controller/instance.rs#L47).
- `drasi_lib::graph::engine::controller::instance::InstanceLease` — struct; [source](../../lib/src/graph/engine/controller/instance.rs#L362).
- `drasi_lib::graph::engine::controller::instance::InstanceSlot` — struct; [source](../../lib/src/graph/engine/controller/instance.rs#L20).
- `drasi_lib::graph::engine::controller::instance::MetadataChange` — struct; [source](../../lib/src/graph/engine/controller/instance.rs#L367).
- `drasi_lib::graph::engine::controller::operations::Operations` — struct; [source](../../lib/src/graph/engine/controller/operations.rs#L19).
- `drasi_lib::graph::engine::controller::operations::ReconciliationReservation` — struct; [source](../../lib/src/graph/engine/controller/operations.rs#L69).
- `drasi_lib::graph::engine::controller::peers::PeerDriver` — struct; [source](../../lib/src/graph/engine/controller/peers.rs#L19).
- `drasi_lib::graph::engine::controller::reconcile::commit::Unbound` — struct; [source](../../lib/src/graph/engine/controller/reconcile/commit.rs#L19).
- `drasi_lib::graph::engine::controller::reconcile::prepare::PreparationSnapshot` — struct; [source](../../lib/src/graph/engine/controller/reconcile/prepare.rs#L31).
- `drasi_lib::graph::engine::controller::reconcile::prepare::Prepared` — struct; [source](../../lib/src/graph/engine/controller/reconcile/prepare.rs#L19).
- `drasi_lib::graph::engine::controller::reconcile::preview::DesiredMutation` — enum; [source](../../lib/src/graph/engine/controller/reconcile/preview.rs#L19).
- `drasi_lib::graph::engine::controller::reconcile::preview::ReconciliationPreview` — struct; [source](../../lib/src/graph/engine/controller/reconcile/preview.rs#L63).
- `drasi_lib::graph::engine::controller::reconcile::report::ReconciliationReport` — struct; [source](../../lib/src/graph/engine/controller/reconcile/report.rs#L19).
- `drasi_lib::graph::engine::controller::retire::RetirementCompletion` — struct; [source](../../lib/src/graph/engine/controller/retire.rs#L19).
- `drasi_lib::graph::engine::controller::states::Active` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L119).
- `drasi_lib::graph::engine::controller::states::Completion` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L133).
- `drasi_lib::graph::engine::controller::states::ControlCompletion` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L263).
- `drasi_lib::graph::engine::controller::states::DrainCompletion` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L257).
- `drasi_lib::graph::engine::controller::states::DrainReply` — enum; [source](../../lib/src/graph/engine/controller/states.rs#L215).
- `drasi_lib::graph::engine::controller::states::Draining` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L233).
- `drasi_lib::graph::engine::controller::states::ExecutionTasks` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L270).
- `drasi_lib::graph::engine::controller::states::FeedbackDrain` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L243).
- `drasi_lib::graph::engine::controller::states::HookScopes` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L35).
- `drasi_lib::graph::engine::controller::states::Operation` — enum; [source](../../lib/src/graph/engine/controller/states.rs#L82).
- `drasi_lib::graph::engine::controller::states::PendingActivation` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L153).
- `drasi_lib::graph::engine::controller::states::Retirement` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L19).
- `drasi_lib::graph::engine::controller::states::Starting` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L141).
- `drasi_lib::graph::engine::controller::states::StopReply` — enum; [source](../../lib/src/graph/engine/controller/states.rs#L185).
- `drasi_lib::graph::engine::controller::states::Stopping` — struct; [source](../../lib/src/graph/engine/controller/states.rs#L177).
- `drasi_lib::graph::engine::controller::wiring::ProvidedBinding` — struct; [source](../../lib/src/graph/engine/controller/wiring.rs#L19).
- `drasi_lib::graph::engine::edge_delivery::<local@941>::Waiting` — type alias; [source](../../lib/src/graph/engine/edge_delivery.rs#L941).
- `drasi_lib::graph::engine::edge_delivery::Admission` — enum; [source](../../lib/src/graph/engine/edge_delivery.rs#L118).
- `drasi_lib::graph::engine::edge_delivery::EdgeDelivery` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L106).
- `drasi_lib::graph::engine::edge_delivery::Replay` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L97).
- `drasi_lib::graph::engine::edge_delivery::Route` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L53).
- `drasi_lib::graph::engine::edge_delivery::Skipped` — type alias; [source](../../lib/src/graph/engine/edge_delivery.rs#L651).
- `drasi_lib::graph::engine::edge_delivery::State` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L64).
- `drasi_lib::graph::engine::edge_delivery::Switches` — struct; [source](../../lib/src/graph/engine/edge_delivery.rs#L635).
- `drasi_lib::graph::engine::emissions::ModelCall` — enum; [source](../../lib/src/graph/engine/emissions.rs#L19).
- `drasi_lib::graph::engine::emissions::OutputDurability` — enum; [source](../../lib/src/graph/engine/emissions.rs#L295).
- `drasi_lib::graph::engine::emissions::OutputStamps` — type alias; [source](../../lib/src/graph/engine/emissions.rs#L256).
- `drasi_lib::graph::engine::error::GraphError` — enum; [source](../../lib/src/graph/engine/error.rs#L92).
- `drasi_lib::graph::engine::error::GraphResult` — type alias; [source](../../lib/src/graph/engine/error.rs#L19).
- `drasi_lib::graph::engine::error::PipeDefinitionError` — struct; [source](../../lib/src/graph/engine/error.rs#L21).
- `drasi_lib::graph::engine::execution::GraphIdentity` — struct; [source](../../lib/src/graph/engine/execution.rs#L169).
- `drasi_lib::graph::engine::execution::Identity` — struct; [source](../../lib/src/graph/engine/execution.rs#L32).
- `drasi_lib::graph::engine::execution::ResourceIdentity` — struct; [source](../../lib/src/graph/engine/execution.rs#L99).
- `drasi_lib::graph::engine::execution::Task` — struct; [source](../../lib/src/graph/engine/execution.rs#L284).
- `drasi_lib::graph::engine::execution::TaskIdentity` — enum; [source](../../lib/src/graph/engine/execution.rs#L162).
- `drasi_lib::graph::engine::execution::Tasks` — struct; [source](../../lib/src/graph/engine/execution.rs#L290).
- `drasi_lib::graph::engine::flow::DeliveryWork` — struct; [source](../../lib/src/graph/engine/flow.rs#L422).
- `drasi_lib::graph::engine::flow::FlowProgress` — struct; [source](../../lib/src/graph/engine/flow.rs#L397).
- `drasi_lib::graph::engine::flow::Incoming` — struct; [source](../../lib/src/graph/engine/flow.rs#L47).
- `drasi_lib::graph::engine::flow::Outgoing` — struct; [source](../../lib/src/graph/engine/flow.rs#L60).
- `drasi_lib::graph::engine::flow::PendingInput` — struct; [source](../../lib/src/graph/engine/flow.rs#L450).
- `drasi_lib::graph::engine::flow::PipeGuard` — struct; [source](../../lib/src/graph/engine/flow.rs#L19).
- `drasi_lib::graph::engine::flow::ReachedChannels` — type alias; [source](../../lib/src/graph/engine/flow.rs#L75).
- `drasi_lib::graph::engine::identity::ComponentConflict` — struct; [source](../../lib/src/graph/engine/identity.rs#L7).
- `drasi_lib::graph::engine::input_progress::Fence` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L323).
- `drasi_lib::graph::engine::input_progress::InputOwner` — enum; [source](../../lib/src/graph/engine/input_progress.rs#L45).
- `drasi_lib::graph::engine::input_progress::InputProgress` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L57).
- `drasi_lib::graph::engine::input_progress::PreparedInput` — struct; [source](../../lib/src/graph/engine/input_progress.rs#L51).
- `drasi_lib::graph::engine::node::NodeObject` — enum; [source](../../lib/src/graph/engine/node.rs#L19).
- `drasi_lib::graph::engine::port_progress::Inner` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L461).
- `drasi_lib::graph::engine::port_progress::JournalMember` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L405).
- `drasi_lib::graph::engine::port_progress::MemberState` — enum; [source](../../lib/src/graph/engine/port_progress.rs#L83).
- `drasi_lib::graph::engine::port_progress::Members` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L445).
- `drasi_lib::graph::engine::port_progress::PathStarts` — type alias; [source](../../lib/src/graph/engine/port_progress.rs#L498).
- `drasi_lib::graph::engine::port_progress::Pin` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L325).
- `drasi_lib::graph::engine::port_progress::PortView` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L501).
- `drasi_lib::graph::engine::port_progress::Recorded` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L98).
- `drasi_lib::graph::engine::port_progress::Saved` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L451).
- `drasi_lib::graph::engine::port_progress::StoredCheckpoint` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L121).
- `drasi_lib::graph::engine::port_progress::StoredView` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L110).
- `drasi_lib::graph::engine::port_progress::Subscriber` — struct; [source](../../lib/src/graph/engine/port_progress.rs#L438).
- `drasi_lib::graph::engine::processing::NodeWorkBudget` — struct; [source](../../lib/src/graph/engine/processing.rs#L43).
- `drasi_lib::graph::engine::processing::SourceRouting` — struct; [source](../../lib/src/graph/engine/processing.rs#L30).
- `drasi_lib::graph::engine::reaction_batching::Flushed` — enum; [source](../../lib/src/graph/engine/reaction_batching.rs#L42).
- `drasi_lib::graph::engine::reaction_batching::ReactionBatchState` — struct; [source](../../lib/src/graph/engine/reaction_batching.rs#L25).
- `drasi_lib::graph::engine::reaction_batching::RetainedInput` — struct; [source](../../lib/src/graph/engine/reaction_batching.rs#L15).
- `drasi_lib::graph::engine::reaction_batching::Settled` — enum; [source](../../lib/src/graph/engine/reaction_batching.rs#L50).
- `drasi_lib::graph::engine::reaction_delivery::FailureAction` — enum; [source](../../lib/src/graph/engine/reaction_delivery.rs#L44).
- `drasi_lib::graph::engine::reaction_delivery::ReactionDeliveryStatus` — struct; [source](../../lib/src/graph/engine/reaction_delivery.rs#L103).
- `drasi_lib::graph::engine::reaction_delivery::Status` — struct; [source](../../lib/src/graph/engine/reaction_delivery.rs#L95).
- `drasi_lib::graph::engine::recovery::Coverage` — struct; [source](../../lib/src/graph/engine/recovery.rs#L16).
- `drasi_lib::graph::engine::registry::GraphRegistrySnapshot` — struct; [source](../../lib/src/graph/engine/registry.rs#L38).
- `drasi_lib::graph::engine::registry::MetadataChanges` — struct; [source](../../lib/src/graph/engine/registry.rs#L18).
- `drasi_lib::graph::engine::resource_tasks::Outcome` — type alias; [source](../../lib/src/graph/engine/resource_tasks.rs#L40).
- `drasi_lib::graph::engine::resource_tasks::ResourceJob` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L48).
- `drasi_lib::graph::engine::resource_tasks::ResourceLease` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L442).
- `drasi_lib::graph::engine::resource_tasks::ResourceOperation` — enum; [source](../../lib/src/graph/engine/resource_tasks.rs#L34).
- `drasi_lib::graph::engine::resource_tasks::ResourceTasks` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L94).
- `drasi_lib::graph::engine::resource_tasks::Value` — struct; [source](../../lib/src/graph/engine/resource_tasks.rs#L42).
- `drasi_lib::graph::engine::retirement::RecoveryFreeze` — struct; [source](../../lib/src/graph/engine/retirement.rs#L36).
- `drasi_lib::graph::engine::retirement::RetirementState` — struct; [source](../../lib/src/graph/engine/retirement.rs#L20).
- `drasi_lib::graph::engine::run::GraphRun` — struct; [source](../../lib/src/graph/engine/run.rs#L19).
- `drasi_lib::graph::engine::snapshot::EdgeDefinition` — struct; [source](../../lib/src/graph/engine/snapshot.rs#L45).
- `drasi_lib::graph::engine::snapshot::EdgeSnapshot` — struct; [source](../../lib/src/graph/engine/snapshot.rs#L77).
- `drasi_lib::graph::engine::snapshot::Endpoint` — struct; [source](../../lib/src/graph/engine/snapshot.rs#L33).
- `drasi_lib::graph::engine::snapshot::GraphSnapshot` — struct; [source](../../lib/src/graph/engine/snapshot.rs#L86).
- `drasi_lib::graph::engine::snapshot::GraphState` — enum; [source](../../lib/src/graph/engine/snapshot.rs#L19).
- `drasi_lib::graph::engine::snapshot::NodeSnapshot` — struct; [source](../../lib/src/graph/engine/snapshot.rs#L65).
- `drasi_lib::graph::engine::specification::ComponentCreationError` — struct; [source](../../lib/src/graph/engine/specification.rs#L865).
- `drasi_lib::graph::engine::specification::ComponentFactory` — trait; [source](../../lib/src/graph/engine/specification.rs#L913).
- `drasi_lib::graph::engine::specification::ComponentSpecification` — struct; [source](../../lib/src/graph/engine/specification.rs#L854).
- `drasi_lib::graph::engine::specification::ComponentUpdateContext` — struct; [source](../../lib/src/graph/engine/specification.rs#L1290).
- `drasi_lib::graph::engine::specification::ComponentUpdateExecution` — struct; [source](../../lib/src/graph/engine/specification.rs#L1305).
- `drasi_lib::graph::engine::specification::ConfigurationField` — struct; [source](../../lib/src/graph/engine/specification.rs#L157).
- `drasi_lib::graph::engine::specification::ConfigurationResolver` — trait; [source](../../lib/src/graph/engine/specification.rs#L1128).
- `drasi_lib::graph::engine::specification::ConfigurationResolverResource` — struct; [source](../../lib/src/graph/engine/specification.rs#L1143).
- `drasi_lib::graph::engine::specification::ConfigurationSchema` — struct; [source](../../lib/src/graph/engine/specification.rs#L209).
- `drasi_lib::graph::engine::specification::ConfigurationType` — enum; [source](../../lib/src/graph/engine/specification.rs#L115).
- `drasi_lib::graph::engine::specification::ConstructedComponent` — struct; [source](../../lib/src/graph/engine/specification.rs#L889).
- `drasi_lib::graph::engine::specification::ConstructionBindings` — struct; [source](../../lib/src/graph/engine/specification.rs#L1314).
- `drasi_lib::graph::engine::specification::ConstructionContext` — struct; [source](../../lib/src/graph/engine/specification.rs#L1270).
- `drasi_lib::graph::engine::specification::CreationCheck` — trait; [source](../../lib/src/graph/engine/specification.rs#L1694).
- `drasi_lib::graph::engine::specification::CreationCheckSlot` — type alias; [source](../../lib/src/graph/engine/specification.rs#L1718).
- `drasi_lib::graph::engine::specification::DeclareContext` — struct; [source](../../lib/src/graph/engine/specification.rs#L1232).
- `drasi_lib::graph::engine::specification::FactoryDescriptor` — struct; [source](../../lib/src/graph/engine/specification.rs#L845).
- `drasi_lib::graph::engine::specification::ResourceCleanup` — trait; [source](../../lib/src/graph/engine/specification.rs#L573).
- `drasi_lib::graph::engine::specification::ResourceConstructor` — trait; [source](../../lib/src/graph/engine/specification.rs#L578).
- `drasi_lib::graph::engine::specification::ResourceHandle` — struct; [source](../../lib/src/graph/engine/specification.rs#L599).
- `drasi_lib::graph::engine::specification::ResourceIdentity` — trait; [source](../../lib/src/graph/engine/specification.rs#L611).
- `drasi_lib::graph::engine::specification::ResourceOwnership` — enum; [source](../../lib/src/graph/engine/specification.rs#L558).
- `drasi_lib::graph::engine::specification::ResourcePurpose` — enum; [source](../../lib/src/graph/engine/specification.rs#L532).
- `drasi_lib::graph::engine::specification::ResourceRequirement` — struct; [source](../../lib/src/graph/engine/specification.rs#L826).
- `drasi_lib::graph::engine::specification::ResourceScopeIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L631).
- `drasi_lib::graph::engine::specification::ResourceSpecification` — struct; [source](../../lib/src/graph/engine/specification.rs#L564).
- `drasi_lib::graph::engine::specification::SharedResourceIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L651).
- `drasi_lib::graph::engine::specification::WeakResourceHandle` — struct; [source](../../lib/src/graph/engine/specification.rs#L670).
- `drasi_lib::graph::engine::specification::WeakResourceIdentity` — trait; [source](../../lib/src/graph/engine/specification.rs#L617).
- `drasi_lib::graph::engine::specification::WeakSharedResourceIdentity` — struct; [source](../../lib/src/graph/engine/specification.rs#L621).
- `drasi_lib::graph::engine::state_lane::ConnectionControl` — struct; [source](../../lib/src/graph/engine/state_lane.rs#L254).
- `drasi_lib::graph::engine::state_lane::StateLane` — struct; [source](../../lib/src/graph/engine/state_lane.rs#L17).
- `drasi_lib::graph::engine::topology::BindingToken` — struct; [source](../../lib/src/graph/engine/topology.rs#L27).
- `drasi_lib::graph::engine::topology::ComponentConstruction` — enum; [source](../../lib/src/graph/engine/topology.rs#L69).
- `drasi_lib::graph::engine::topology::DesiredComponent` — struct; [source](../../lib/src/graph/engine/topology.rs#L75).
- `drasi_lib::graph::engine::topology::DesiredPipe` — enum; [source](../../lib/src/graph/engine/topology.rs#L45).
- `drasi_lib::graph::engine::topology::DesiredRelationship` — struct; [source](../../lib/src/graph/engine/topology.rs#L89).
- `drasi_lib::graph::engine::topology::DesiredTopology` — struct; [source](../../lib/src/graph/engine/topology.rs#L97).
- `drasi_lib::graph::engine::topology::FactoryRegistry` — struct; [source](../../lib/src/graph/engine/topology.rs#L136).
- `drasi_lib::graph::engine::topology::TopologyBindings` — struct; [source](../../lib/src/graph/engine/topology.rs#L286).
- `drasi_lib::graph::engine::update_plan::UpdateSide` — struct; [source](../../lib/src/graph/engine/update_plan.rs#L41).
- `drasi_lib::graph::inspection::GraphInspection` — struct; [source](../../lib/src/graph/inspection.rs#L35).
- `drasi_lib::graph::inspection::GraphInspectionResource` — struct; [source](../../lib/src/graph/inspection.rs#L191).
- `drasi_lib::graph::inspection::GraphInspector` — struct; [source](../../lib/src/graph/inspection.rs#L77).
- `drasi_lib::graph::inspection::History` — struct; [source](../../lib/src/graph/inspection.rs#L61).
- `drasi_lib::graph::inspection::InspectionState` — struct; [source](../../lib/src/graph/inspection.rs#L65).
- `drasi_lib::graph::inspection::PublicationObserver` — trait; [source](../../lib/src/graph/inspection.rs#L71).
- `drasi_lib::graph::inspection::TopologySource` — struct; [source](../../lib/src/graph/inspection.rs#L201).
- `drasi_lib::graph::inspection::TopologySourceFactory` — struct; [source](../../lib/src/graph/inspection.rs#L721).
- `drasi_lib::graph::inspection::entities::ComponentEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L137).
- `drasi_lib::graph::inspection::entities::ComponentEntityConstruction` — enum; [source](../../lib/src/graph/inspection/entities.rs#L122).
- `drasi_lib::graph::inspection::entities::GraphEntity` — enum; [source](../../lib/src/graph/inspection/entities.rs#L340).
- `drasi_lib::graph::inspection::entities::GraphEntityId` — enum; [source](../../lib/src/graph/inspection/entities.rs#L28).
- `drasi_lib::graph::inspection::entities::GraphEntityKind` — enum; [source](../../lib/src/graph/inspection/entities.rs#L107).
- `drasi_lib::graph::inspection::entities::GraphEntityLink` — struct; [source](../../lib/src/graph/inspection/entities.rs#L414).
- `drasi_lib::graph::inspection::entities::GraphEntityLinkKind` — enum; [source](../../lib/src/graph/inspection/entities.rs#L370).
- `drasi_lib::graph::inspection::entities::GraphTopology` — struct; [source](../../lib/src/graph/inspection/entities.rs#L425).
- `drasi_lib::graph::inspection::entities::PipeEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L236).
- `drasi_lib::graph::inspection::entities::PipeRepresentation` — enum; [source](../../lib/src/graph/inspection/entities.rs#L226).
- `drasi_lib::graph::inspection::entities::PluginEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L183).
- `drasi_lib::graph::inspection::entities::PluginFamilyEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L202).
- `drasi_lib::graph::inspection::entities::ResourceEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L173).
- `drasi_lib::graph::inspection::entities::SubscriptionPipeEntity` — struct; [source](../../lib/src/graph/inspection/entities.rs#L287).
- `drasi_lib::graph::inspection::inventory::GraphInventory` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L96).
- `drasi_lib::graph::inspection::inventory::GraphScope` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L21).
- `drasi_lib::graph::inspection::inventory::GraphScopeOwner` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L67).
- `drasi_lib::graph::inspection::inventory::GraphScopeSnapshot` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L76).
- `drasi_lib::graph::inspection::inventory::ScopedGraphEntityId` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L58).
- `drasi_lib::graph::inspection::inventory::ScopedGraphEntityLink` — struct; [source](../../lib/src/graph/inspection/inventory.rs#L85).
- `drasi_lib::graph::instance::DriverPublication` — struct; [source](../../lib/src/graph/instance.rs#L206).
- `drasi_lib::graph::instance::DriverState` — enum; [source](../../lib/src/graph/instance.rs#L159).
- `drasi_lib::graph::instance::Entry` — struct; [source](../../lib/src/graph/instance.rs#L234).
- `drasi_lib::graph::instance::GraphCleanupError` — struct; [source](../../lib/src/graph/instance.rs#L46).
- `drasi_lib::graph::instance::GraphHandle` — struct; [source](../../lib/src/graph/instance.rs#L508).
- `drasi_lib::graph::instance::GraphInfo` — struct; [source](../../lib/src/graph/instance.rs#L38).
- `drasi_lib::graph::instance::GraphLease` — struct; [source](../../lib/src/graph/instance.rs#L167).
- `drasi_lib::graph::instance::GraphSlot` — struct; [source](../../lib/src/graph/instance.rs#L166).
- `drasi_lib::graph::instance::InstanceGraph` — struct; [source](../../lib/src/graph/instance.rs#L612).
- `drasi_lib::graph::instance::InstanceLifecycle` — struct; [source](../../lib/src/graph/instance.rs#L602).
- `drasi_lib::graph::instance::PendingComponents` — struct; [source](../../lib/src/graph/instance.rs#L926).
- `drasi_lib::graph::instance::RejectedBatches` — struct; [source](../../lib/src/graph/instance.rs#L108).
- `drasi_lib::graph::instance::StartupCancellation` — struct; [source](../../lib/src/graph/instance.rs#L674).
- `drasi_lib::graph::instance::components::ComponentBatch` — struct; [source](../../lib/src/graph/instance/components.rs#L12).
- `drasi_lib::graph::instance::components::ComponentBatchBuilder` — struct; [source](../../lib/src/graph/instance/components.rs#L39).
- `drasi_lib::graph::instance::components::ComponentBatchDeclaration` — type alias; [source](../../lib/src/graph/instance/components.rs#L9).
- `drasi_lib::graph::instance::creation::ComponentIds` — struct; [source](../../lib/src/graph/instance/creation.rs#L6).
- `drasi_lib::graph::instance::ops::InstanceConfigurationSnapshot` — struct; [source](../../lib/src/graph/instance/ops.rs#L19).
- `drasi_lib::graph::output::bindings::OutputBindingError` — enum; [source](../../lib/src/graph/output/bindings.rs#L87).
- `drasi_lib::graph::output::bindings::OutputBindingState` — struct; [source](../../lib/src/graph/output/bindings.rs#L340).
- `drasi_lib::graph::output::bindings::OutputBindings` — struct; [source](../../lib/src/graph/output/bindings.rs#L36).
- `drasi_lib::graph::output::bindings::OutputDestination` — struct; [source](../../lib/src/graph/output/bindings.rs#L22).
- `drasi_lib::graph::output::bindings::OutputReservations` — struct; [source](../../lib/src/graph/output/bindings.rs#L60).
- `drasi_lib::graph::output::bindings::Record` — struct; [source](../../lib/src/graph/output/bindings.rs#L111).
- `drasi_lib::graph::output::bindings::SharedDestination` — struct; [source](../../lib/src/graph/output/bindings.rs#L45).
- `drasi_lib::graph::output::bindings::StandaloneOwner` — struct; [source](../../lib/src/graph/output/bindings.rs#L350).
- `drasi_lib::graph::output::catalogue::Baseline` — enum; [source](../../lib/src/graph/output/catalogue.rs#L852).
- `drasi_lib::graph::output::catalogue::CapturedView` — struct; [source](../../lib/src/graph/output/catalogue.rs#L858).
- `drasi_lib::graph::output::catalogue::CurrentStateRead` — struct; [source](../../lib/src/graph/output/catalogue.rs#L891).
- `drasi_lib::graph::output::catalogue::FencedOutputFollow` — struct; [source](../../lib/src/graph/output/catalogue.rs#L966).
- `drasi_lib::graph::output::catalogue::OutputCatalogue` — struct; [source](../../lib/src/graph/output/catalogue.rs#L86).
- `drasi_lib::graph::output::catalogue::OutputCatchUp` — struct; [source](../../lib/src/graph/output/catalogue.rs#L494).
- `drasi_lib::graph::output::catalogue::OutputHandle` — struct; [source](../../lib/src/graph/output/catalogue.rs#L502).
- `drasi_lib::graph::output::catalogue::OutputReadDescription` — struct; [source](../../lib/src/graph/output/catalogue.rs#L71).
- `drasi_lib::graph::output::catalogue::ProviderAttachment` — struct; [source](../../lib/src/graph/output/catalogue.rs#L105).
- `drasi_lib::graph::output::catalogue::Provision` — enum; [source](../../lib/src/graph/output/catalogue.rs#L60).
- `drasi_lib::graph::output::catalogue::ReadResult` — type alias; [source](../../lib/src/graph/output/catalogue.rs#L40).
- `drasi_lib::graph::output::catalogue::Resolved` — struct; [source](../../lib/src/graph/output/catalogue.rs#L93).
- `drasi_lib::graph::output::catalogue::projection::ProjectionRoute` — struct; [source](../../lib/src/graph/output/catalogue/projection.rs#L14).
- `drasi_lib::graph::output::catalogue::projection::Stage` — struct; [source](../../lib/src/graph/output/catalogue/projection.rs#L7).
- `drasi_lib::graph::output::state_transfer::CurrentStateOptions` — struct; [source](../../lib/src/graph/output/state_transfer.rs#L54).
- `drasi_lib::graph::output::state_transfer::ReadResult` — type alias; [source](../../lib/src/graph/output/state_transfer.rs#L23).
- `drasi_lib::graph::output::state_transfer::Records` — type alias; [source](../../lib/src/graph/output/state_transfer.rs#L61).
- `drasi_lib::graph::output::state_transfer::SnapshotBatchLimits` — struct; [source](../../lib/src/graph/output/state_transfer.rs#L25).
- `drasi_lib::graph::output::state_transfer::SnapshotBatches` — struct; [source](../../lib/src/graph/output/state_transfer.rs#L63).
- `drasi_lib::graph::output::state_transfer::StateTransfer` — enum; [source](../../lib/src/graph/output/state_transfer.rs#L42).
- `drasi_lib::graph::output::state_transfer::file::DigestBytes` — type alias; [source](../../lib/src/graph/output/state_transfer/file.rs#L20).
- `drasi_lib::graph::output::state_transfer::file::FileTransfer` — struct; [source](../../lib/src/graph/output/state_transfer/file.rs#L60).
- `drasi_lib::graph::output::state_transfer::file::FileWriter` — struct; [source](../../lib/src/graph/output/state_transfer/file.rs#L70).
- `drasi_lib::graph::output::state_transfer::lane::Control` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L35).
- `drasi_lib::graph::output::state_transfer::lane::Import` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L312).
- `drasi_lib::graph::output::state_transfer::lane::Lane` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L398).
- `drasi_lib::graph::output::state_transfer::lane::Packet` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L84).
- `drasi_lib::graph::output::state_transfer::lane::Phase` — enum; [source](../../lib/src/graph/output/state_transfer/lane.rs#L78).
- `drasi_lib::graph::output::state_transfer::lane::PipeResult` — type alias; [source](../../lib/src/graph/output/state_transfer/lane.rs#L26).
- `drasi_lib::graph::output::state_transfer::lane::Receiver` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L318).
- `drasi_lib::graph::output::state_transfer::lane::Sender` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L91).
- `drasi_lib::graph::output::state_transfer::lane::Sending` — struct; [source](../../lib/src/graph/output/state_transfer/lane.rs#L72).
- `drasi_lib::graph::output::state_transfer::lane::Status` — enum; [source](../../lib/src/graph/output/state_transfer/lane.rs#L28).
- `drasi_lib::graph::pipe::AcceptanceState` — enum; [source](../../lib/src/graph/pipe.rs#L85).
- `drasi_lib::graph::pipe::Acknowledgement` — trait; [source](../../lib/src/graph/pipe.rs#L128).
- `drasi_lib::graph::pipe::BatchSendFailure` — struct; [source](../../lib/src/graph/pipe.rs#L119).
- `drasi_lib::graph::pipe::Delivery` — struct; [source](../../lib/src/graph/pipe.rs#L141).
- `drasi_lib::graph::pipe::EnqueueReceipt` — struct; [source](../../lib/src/graph/pipe.rs#L36).
- `drasi_lib::graph::pipe::EnvelopeReceiver` — trait; [source](../../lib/src/graph/pipe.rs#L309).
- `drasi_lib::graph::pipe::EnvelopeSender` — trait; [source](../../lib/src/graph/pipe.rs#L198).
- `drasi_lib::graph::pipe::HandlingOutcome` — enum; [source](../../lib/src/graph/pipe.rs#L65).
- `drasi_lib::graph::pipe::InputMergePolicy` — enum; [source](../../lib/src/graph/pipe.rs#L91).
- `drasi_lib::graph::pipe::Pipe` — trait; [source](../../lib/src/graph/pipe.rs#L353).
- `drasi_lib::graph::pipe::RetainedInput` — trait; [source](../../lib/src/graph/pipe.rs#L251).
- `drasi_lib::graph::pipe::RetainedInputs` — struct; [source](../../lib/src/graph/pipe.rs#L266).
- `drasi_lib::graph::pipe::SendFailure` — struct; [source](../../lib/src/graph/pipe.rs#L74).
- `drasi_lib::graph::pipe::batching::BatchBuffer` — struct; [source](../../lib/src/graph/pipe/batching.rs#L10).
- `drasi_lib::graph::pipe::bounded::<local@67>::ObservedControl` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L67).
- `drasi_lib::graph::pipe::bounded::BoundedPipe` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L514).
- `drasi_lib::graph::pipe::bounded::BoundedPipeConfig` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L215).
- `drasi_lib::graph::pipe::bounded::ByteBoundedPipeConfig` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L246).
- `drasi_lib::graph::pipe::bounded::ByteBudget` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L330).
- `drasi_lib::graph::pipe::bounded::ByteEnvelope` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L335).
- `drasi_lib::graph::pipe::bounded::Closure` — enum; [source](../../lib/src/graph/pipe/bounded.rs#L377).
- `drasi_lib::graph::pipe::bounded::Control` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L384).
- `drasi_lib::graph::pipe::bounded::PipeControl` — trait; [source](../../lib/src/graph/pipe/bounded.rs#L33).
- `drasi_lib::graph::pipe::bounded::PipeProvider` — trait; [source](../../lib/src/graph/pipe/bounded.rs#L106).
- `drasi_lib::graph::pipe::bounded::ProvidedPipe` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L56).
- `drasi_lib::graph::pipe::bounded::Queue` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L529).
- `drasi_lib::graph::pipe::bounded::QueuedEnvelope` — trait; [source](../../lib/src/graph/pipe/bounded.rs#L296).
- `drasi_lib::graph::pipe::bounded::Receiver` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L463).
- `drasi_lib::graph::pipe::bounded::Sender` — struct; [source](../../lib/src/graph/pipe/bounded.rs#L416).
- `drasi_lib::graph::pipe::broadcast::BroadcastLagPolicy` — enum; [source](../../lib/src/graph/pipe/broadcast.rs#L31).
- `drasi_lib::graph::pipe::broadcast::BroadcastPipe` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L200).
- `drasi_lib::graph::pipe::broadcast::BroadcastPipeConfig` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L40).
- `drasi_lib::graph::pipe::broadcast::Queue` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L71).
- `drasi_lib::graph::pipe::broadcast::Receiver` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L158).
- `drasi_lib::graph::pipe::broadcast::Sender` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L126).
- `drasi_lib::graph::pipe::broadcast::Shared` — struct; [source](../../lib/src/graph/pipe/broadcast.rs#L78).
- `drasi_lib::graph::pipe::feedback::Activity` — struct; [source](../../lib/src/graph/pipe/feedback.rs#L32).
- `drasi_lib::graph::pipe::feedback::State` — struct; [source](../../lib/src/graph/pipe/feedback.rs#L24).
- `drasi_lib::graph::pipe::feedback::Work` — struct; [source](../../lib/src/graph/pipe/feedback.rs#L38).
- `drasi_lib::graph::pipe::journal_budget::JournalAppend` — struct; [source](../../lib/src/graph/pipe/journal_budget.rs#L14).
- `drasi_lib::graph::pipe::journal_budget::JournalBudget` — struct; [source](../../lib/src/graph/pipe/journal_budget.rs#L8).
- `drasi_lib::graph::pipe::metrics::PipeMetrics` — struct; [source](../../lib/src/graph/pipe/metrics.rs#L29).
- `drasi_lib::graph::pipe::metrics::PipeMetricsSnapshot` — struct; [source](../../lib/src/graph/pipe/metrics.rs#L17).
- `drasi_lib::graph::pipe::ordered_heap::Head` — type alias; [source](../../lib/src/graph/pipe/ordered_heap.rs#L81).
- `drasi_lib::graph::pipe::ordered_heap::OrderedHeap` — struct; [source](../../lib/src/graph/pipe/ordered_heap.rs#L88).
- `drasi_lib::graph::pipe::ordered_heap::PriorityQueueEvent` — struct; [source](../../lib/src/graph/pipe/ordered_heap.rs#L18).
- `drasi_lib::graph::pipe::ordered_heap::QueueOrder` — trait; [source](../../lib/src/graph/pipe/ordered_heap.rs#L10).
- `drasi_lib::graph::pipe::ordered_heap::StreamKey` — enum; [source](../../lib/src/graph/pipe/ordered_heap.rs#L75).
- `drasi_lib::graph::pipe::qos::Binding` — struct; [source](../../lib/src/graph/pipe/qos.rs#L329).
- `drasi_lib::graph::pipe::qos::Bindings` — struct; [source](../../lib/src/graph/pipe/qos.rs#L320).
- `drasi_lib::graph::pipe::qos::Cursor` — struct; [source](../../lib/src/graph/pipe/qos.rs#L55).
- `drasi_lib::graph::pipe::qos::Metadata` — struct; [source](../../lib/src/graph/pipe/qos.rs#L62).
- `drasi_lib::graph::pipe::qos::Persistent` — struct; [source](../../lib/src/graph/pipe/qos.rs#L336).
- `drasi_lib::graph::pipe::qos::QosChannel` — struct; [source](../../lib/src/graph/pipe/qos.rs#L375).
- `drasi_lib::graph::pipe::qos::QosChannelProgress` — struct; [source](../../lib/src/graph/pipe/qos.rs#L396).
- `drasi_lib::graph::pipe::qos::QosJournalOptions` — struct; [source](../../lib/src/graph/pipe/qos.rs#L406).
- `drasi_lib::graph::pipe::qos::State` — struct; [source](../../lib/src/graph/pipe/qos.rs#L96).
- `drasi_lib::graph::pipe::qos::admission::AdmissionOptions` — struct; [source](../../lib/src/graph/pipe/qos/admission.rs#L14).
- `drasi_lib::graph::pipe::qos::admission::AdmissionState` — struct; [source](../../lib/src/graph/pipe/qos/admission.rs#L101).
- `drasi_lib::graph::pipe::qos::admission::Producer` — struct; [source](../../lib/src/graph/pipe/qos/admission.rs#L92).
- `drasi_lib::graph::pipe::qos::admission::Receipt` — struct; [source](../../lib/src/graph/pipe/qos/admission.rs#L85).
- `drasi_lib::graph::pipe::qos::admission::WakeIfFenced` — struct; [source](../../lib/src/graph/pipe/qos/admission.rs#L75).
- `drasi_lib::graph::pipe::qos::channel::WakeOnDrop` — struct; [source](../../lib/src/graph/pipe/qos/channel.rs#L330).
- `drasi_lib::graph::pipe::qos::config::QosChannelDefinition` — struct; [source](../../lib/src/graph/pipe/qos/config.rs#L18).
- `drasi_lib::graph::pipe::qos::config::QosPipeConfig` — struct; [source](../../lib/src/graph/pipe/qos/config.rs#L104).
- `drasi_lib::graph::pipe::qos::config::SubscriptionStart` — enum; [source](../../lib/src/graph/pipe/qos/config.rs#L8).
- `drasi_lib::graph::pipe::qos::endpoint::Ack` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L117).
- `drasi_lib::graph::pipe::qos::endpoint::BatchAck` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L169).
- `drasi_lib::graph::pipe::qos::endpoint::BatchCollection` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L152).
- `drasi_lib::graph::pipe::qos::endpoint::BatchLease` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L156).
- `drasi_lib::graph::pipe::qos::endpoint::Endpoint` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L8).
- `drasi_lib::graph::pipe::qos::endpoint::QosPipe` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L487).
- `drasi_lib::graph::pipe::qos::endpoint::Receiver` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L146).
- `drasi_lib::graph::pipe::qos::endpoint::RetainedCursor` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L200).
- `drasi_lib::graph::pipe::qos::endpoint::Sender` — struct; [source](../../lib/src/graph/pipe/qos/endpoint.rs#L103).
- `drasi_lib::graph::pipe::qos::ingress::ActivationFailure` — enum; [source](../../lib/src/graph/pipe/qos/ingress.rs#L93).
- `drasi_lib::graph::pipe::qos::ingress::AdmissionActivation` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L730).
- `drasi_lib::graph::pipe::qos::ingress::AdmissionLease` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L724).
- `drasi_lib::graph::pipe::qos::ingress::Binding` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L83).
- `drasi_lib::graph::pipe::qos::ingress::FeedbackAdmission` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L908).
- `drasi_lib::graph::pipe::qos::ingress::QueuedRequest` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L13).
- `drasi_lib::graph::pipe::qos::ingress::Reply` — type alias; [source](../../lib/src/graph/pipe/qos/ingress.rs#L11).
- `drasi_lib::graph::pipe::qos::ingress::Request` — enum; [source](../../lib/src/graph/pipe/qos/ingress.rs#L18).
- `drasi_lib::graph::pipe::qos::ingress::SourceAdmission` — struct; [source](../../lib/src/graph/pipe/qos/ingress.rs#L66).
- `drasi_lib::graph::pipe::qos::recovery::QosRecoveryOptions` — enum; [source](../../lib/src/graph/pipe/qos/recovery.rs#L6).
- `drasi_lib::graph::pipe::qos::replay::ReplayOptions` — struct; [source](../../lib/src/graph/pipe/qos/replay.rs#L12).
- `drasi_lib::graph::pipe::qos::replay::ReplayScan` — struct; [source](../../lib/src/graph/pipe/qos/replay.rs#L47).
- `drasi_lib::graph::pipe::qos::replay::ReplaySetup` — struct; [source](../../lib/src/graph/pipe/qos/replay.rs#L250).
- `drasi_lib::graph::pipe::qos::replay::ReplayState` — struct; [source](../../lib/src/graph/pipe/qos/replay.rs#L35).
- `drasi_lib::graph::pipe::qos::retirement::QosRetirement` — struct; [source](../../lib/src/graph/pipe/qos/retirement.rs#L6).
- `drasi_lib::graph::pipe::qos::shared::Action` — enum; [source](../../lib/src/graph/pipe/qos/shared.rs#L157).
- `drasi_lib::graph::pipe::qos::shared::QosReservation` — struct; [source](../../lib/src/graph/pipe/qos/shared.rs#L118).
- `drasi_lib::graph::pipe::qos::shared::Reply` — type alias; [source](../../lib/src/graph/pipe/qos/shared.rs#L207).
- `drasi_lib::graph::pipe::qos::shared::SharedChannel` — struct; [source](../../lib/src/graph/pipe/qos/shared.rs#L19).
- `drasi_lib::graph::pipe::qos::shared::SharedMutation` — struct; [source](../../lib/src/graph/pipe/qos/shared.rs#L209).
- `drasi_lib::graph::pipe::qos::shared::SubscriberWrite` — struct; [source](../../lib/src/graph/pipe/qos/shared.rs#L183).
- `drasi_lib::graph::pipe::qos::shared::Update` — struct; [source](../../lib/src/graph/pipe/qos/shared.rs#L202).
- `drasi_lib::graph::pipe::ranked::Binding` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L44).
- `drasi_lib::graph::pipe::ranked::Closure` — enum; [source](../../lib/src/graph/pipe/ranked.rs#L37).
- `drasi_lib::graph::pipe::ranked::Control` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L253).
- `drasi_lib::graph::pipe::ranked::Entry` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L50).
- `drasi_lib::graph::pipe::ranked::RankedInputPipeConfig` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L27).
- `drasi_lib::graph::pipe::ranked::RankedInputQueue` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L76).
- `drasi_lib::graph::pipe::ranked::RankedPipe` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L457).
- `drasi_lib::graph::pipe::ranked::Receiver` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L408).
- `drasi_lib::graph::pipe::ranked::Sender` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L288).
- `drasi_lib::graph::pipe::ranked::State` — struct; [source](../../lib/src/graph/pipe/ranked.rs#L67).
- `drasi_lib::graph::pipe::retained::Ack` — struct; [source](../../lib/src/graph/pipe/retained.rs#L284).
- `drasi_lib::graph::pipe::retained::BatchAck` — struct; [source](../../lib/src/graph/pipe/retained.rs#L349).
- `drasi_lib::graph::pipe::retained::BatchCollection` — struct; [source](../../lib/src/graph/pipe/retained.rs#L328).
- `drasi_lib::graph::pipe::retained::BatchCursor` — struct; [source](../../lib/src/graph/pipe/retained.rs#L337).
- `drasi_lib::graph::pipe::retained::BatchLease` — struct; [source](../../lib/src/graph/pipe/retained.rs#L333).
- `drasi_lib::graph::pipe::retained::Receiver` — struct; [source](../../lib/src/graph/pipe/retained.rs#L322).
- `drasi_lib::graph::pipe::retained::ReplayGapPolicy` — enum; [source](../../lib/src/graph/pipe/retained.rs#L32).
- `drasi_lib::graph::pipe::retained::RetainedPipe` — struct; [source](../../lib/src/graph/pipe/retained.rs#L601).
- `drasi_lib::graph::pipe::retained::RetainedPipeConfig` — struct; [source](../../lib/src/graph/pipe/retained.rs#L48).
- `drasi_lib::graph::pipe::retained::RetainedStoreResource` — struct; [source](../../lib/src/graph/pipe/retained.rs#L39).
- `drasi_lib::graph::pipe::retained::SendAdmission` — struct; [source](../../lib/src/graph/pipe/retained.rs#L203).
- `drasi_lib::graph::pipe::retained::Sender` — struct; [source](../../lib/src/graph/pipe/retained.rs#L214).
- `drasi_lib::graph::pipe::retained::Shared` — struct; [source](../../lib/src/graph/pipe/retained.rs#L152).
- `drasi_lib::graph::pipe::retained::State` — struct; [source](../../lib/src/graph/pipe/retained.rs#L144).
- `drasi_lib::graph::pipe::retained_store::IndexedEnvelopeStore` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L377).
- `drasi_lib::graph::pipe::retained_store::IndexedJournalOptions` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L407).
- `drasi_lib::graph::pipe::retained_store::IndexedState` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L397).
- `drasi_lib::graph::pipe::retained_store::MemoryEnvelopeStore` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L133).
- `drasi_lib::graph::pipe::retained_store::MemoryState` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L124).
- `drasi_lib::graph::pipe::retained_store::RetainedEnvelopeStore` — trait; [source](../../lib/src/graph/pipe/retained_store.rs#L68).
- `drasi_lib::graph::pipe::retained_store::RetentionPolicy` — enum; [source](../../lib/src/graph/pipe/retained_store.rs#L37).
- `drasi_lib::graph::pipe::retained_store::StoredEnvelope` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L62).
- `drasi_lib::graph::pipe::retained_store::WriteFence` — struct; [source](../../lib/src/graph/pipe/retained_store.rs#L639).
- `drasi_lib::graph::pipe::shared_storage::SharedStorageGroup` — struct; [source](../../lib/src/graph/pipe/shared_storage.rs#L14).
- `drasi_lib::graph::query::ContinuousQueryFactory` — struct; [source](../../lib/src/graph/query.rs#L216).
- `drasi_lib::graph::query::QueryStateStoreResource` — struct; [source](../../lib/src/graph/query.rs#L82).
- `drasi_lib::graph::query::api::GraphQueryProgress` — struct; [source](../../lib/src/graph/query/api.rs#L44).
- `drasi_lib::graph::query::api::QueryApi` — struct; [source](../../lib/src/graph/query/api.rs#L51).
- `drasi_lib::graph::query::api::QueryApiOutput` — enum; [source](../../lib/src/graph/query/api.rs#L34).
- `drasi_lib::graph::query::bootstrap::BootstrapRetirement` — trait; [source](../../lib/src/graph/query/bootstrap.rs#L118).
- `drasi_lib::graph::query::bootstrap::QueryBootstrapResource` — struct; [source](../../lib/src/graph/query/bootstrap.rs#L268).
- `drasi_lib::graph::query::bootstrap::SubscriberBootstrapProvider` — trait; [source](../../lib/src/graph/query/bootstrap.rs#L126).
- `drasi_lib::graph::query::configuration::QueryDeclaration` — struct; [source](../../lib/src/graph/query/configuration.rs#L13).
- `drasi_lib::graph::query::configuration::QueryMiddlewareResource` — struct; [source](../../lib/src/graph/query/configuration.rs#L11).
- `drasi_lib::graph::query::construction::QueryAuthoring` — trait; [source](../../lib/src/graph/query/construction.rs#L21).
- `drasi_lib::graph::query::construction::QueryConstruction` — struct; [source](../../lib/src/graph/query/construction.rs#L47).
- `drasi_lib::graph::query::construction::QueryConstructor` — trait; [source](../../lib/src/graph/query/construction.rs#L82).
- `drasi_lib::graph::query::construction::QueryFactoryNotRegistered` — struct; [source](../../lib/src/graph/query/construction.rs#L17).
- `drasi_lib::graph::query::pipeline::InstanceStateStore` — struct; [source](../../lib/src/graph/query/pipeline.rs#L83).
- `drasi_lib::graph::query::pipeline::MemoryQueryProvider` — struct; [source](../../lib/src/graph/query/pipeline.rs#L32).
- `drasi_lib::graph::query::pipeline::PipelineBuilder` — struct; [source](../../lib/src/graph/query/pipeline.rs#L130).
- `drasi_lib::graph::query::scheduling::QueryControlWakeup` — struct; [source](../../lib/src/graph/query/scheduling.rs#L171); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::graph::query::scheduling::QueryScheduledSource` — struct; [source](../../lib/src/graph/query/scheduling.rs#L186).
- `drasi_lib::graph::query::scheduling::QueryScheduledSourceFactory` — struct; [source](../../lib/src/graph/query/scheduling.rs#L329).
- `drasi_lib::graph::query::scheduling::QuerySchedulingObservation` — struct; [source](../../lib/src/graph/query/scheduling.rs#L134).
- `drasi_lib::graph::query::scheduling::QuerySchedulingResource` — struct; [source](../../lib/src/graph/query/scheduling.rs#L28).
- `drasi_lib::graph::query::scheduling::QuerySchedulingSession` — struct; [source](../../lib/src/graph/query/scheduling.rs#L127).
- `drasi_lib::graph::recovery::ComponentRecovery` — struct; [source](../../lib/src/graph/recovery.rs#L77).
- `drasi_lib::graph::recovery::ProcessingRecovery` — enum; [source](../../lib/src/graph/recovery.rs#L68).
- `drasi_lib::graph::recovery::RecoveryGuarantee` — enum; [source](../../lib/src/graph/recovery.rs#L44).
- `drasi_lib::graph::recovery::RecoveryIncompatibility` — enum; [source](../../lib/src/graph/recovery.rs#L266).
- `drasi_lib::graph::recovery::RecoveryIssue` — struct; [source](../../lib/src/graph/recovery.rs#L290).
- `drasi_lib::graph::recovery::RecoveryParticipant` — enum; [source](../../lib/src/graph/recovery.rs#L256).
- `drasi_lib::graph::recovery::RecoveryPathReport` — struct; [source](../../lib/src/graph/recovery.rs#L298).
- `drasi_lib::graph::recovery::RecoveryRequirement` — struct; [source](../../lib/src/graph/recovery.rs#L58).
- `drasi_lib::graph::recovery::RecoveryScope` — enum; [source](../../lib/src/graph/recovery.rs#L28).
- `drasi_lib::graph::recovery::RecoveryValidationError` — struct; [source](../../lib/src/graph/recovery.rs#L313).
- `drasi_lib::graph::recovery::producer_progress::GraphInputProgress` — struct; [source](../../lib/src/graph/recovery/producer_progress.rs#L57).
- `drasi_lib::graph::recovery::producer_progress::InputOrder` — enum; [source](../../lib/src/graph/recovery/producer_progress.rs#L109).
- `drasi_lib::graph::recovery::producer_progress::PositionedInput` — struct; [source](../../lib/src/graph/recovery/producer_progress.rs#L128).
- `drasi_lib::graph::recovery::producer_progress::ProducerBoundary` — enum; [source](../../lib/src/graph/recovery/producer_progress.rs#L134).
- `drasi_lib::graph::recovery::producer_progress::QueryInputOwner` — struct; [source](../../lib/src/graph/recovery/producer_progress.rs#L34).
- `drasi_lib::graph::recovery::producer_progress::RecordedOwner` — struct; [source](../../lib/src/graph/recovery/producer_progress.rs#L121).
- `drasi_lib::graph::recovery::source_progress::CommittedProgressPublication` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L759).
- `drasi_lib::graph::recovery::source_progress::CommittedPublicationOwner` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L769).
- `drasi_lib::graph::recovery::source_progress::InputBoundary` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L163).
- `drasi_lib::graph::recovery::source_progress::InputPositionBinding` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L130).
- `drasi_lib::graph::recovery::source_progress::PortViewBinding` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L226).
- `drasi_lib::graph::recovery::source_progress::QuerySourceProgress` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L214).
- `drasi_lib::graph::recovery::source_progress::QuerySourceProgressResource` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L755).
- `drasi_lib::graph::recovery::source_progress::SourceProgressReader` — enum; [source](../../lib/src/graph/recovery/source_progress.rs#L34).
- `drasi_lib::graph::recovery::source_progress::VolatileWriter` — struct; [source](../../lib/src/graph/recovery/source_progress.rs#L174).
- `drasi_lib::graph::runtime::InitialDeclarations` — struct; [source](../../lib/src/graph/runtime.rs#L39).
- `drasi_lib::graph::runtime::Runtime` — struct; [source](../../lib/src/graph/runtime.rs#L183).
- `drasi_lib::graph::runtime::events::ComponentKinds` — struct; [source](../../lib/src/graph/runtime/events.rs#L31).
- `drasi_lib::graph::runtime::events::Events` — struct; [source](../../lib/src/graph/runtime/events.rs#L23).
- `drasi_lib::graph::runtime::events::PublicComponent` — struct; [source](../../lib/src/graph/runtime/events.rs#L36).
- `drasi_lib::graph::runtime::graph_query::GraphQuery` — struct; [source](../../lib/src/graph/runtime/graph_query.rs#L25).
- `drasi_lib::graph::runtime::graph_query::update::GraphQueryUpdate` — struct; [source](../../lib/src/graph/runtime/graph_query/update.rs#L8).
- `drasi_lib::graph::runtime::managed::QueryInputDeclaration` — struct; [source](../../lib/src/graph/runtime/managed.rs#L6).
- `drasi_lib::lib_core::ConfigurationContext` — struct; [source](../../lib/src/lib_core.rs#L226).
- `drasi_lib::lib_core::DrasiLib` — struct; [source](../../lib/src/lib_core.rs#L61).
- `drasi_lib::lib_core::ShutdownCompletion` — enum; [source](../../lib/src/lib_core.rs#L34).
- `drasi_lib::lib_core::ShutdownOutcome` — struct; [source](../../lib/src/lib_core.rs#L47).
- `drasi_lib::lib_core::inspection::InspectionApi` — struct; [source](../../lib/src/lib_core/inspection.rs#L29).
- `drasi_lib::lib_core::state_guard::StateGuard` — struct; [source](../../lib/src/lib_core/state_guard.rs#L24).
- `drasi_lib::management::<local@218>::Visitor` — struct; [source](../../lib/src/management.rs#L218).
- `drasi_lib::management::ComponentDefinition` — struct; [source](../../lib/src/management.rs#L95).
- `drasi_lib::management::ComponentRemoval` — struct; [source](../../lib/src/management.rs#L612).
- `drasi_lib::management::DesiredInstance` — struct; [source](../../lib/src/management.rs#L137).
- `drasi_lib::management::DesiredProvider` — struct; [source](../../lib/src/management.rs#L172).
- `drasi_lib::management::ManagementOptions` — struct; [source](../../lib/src/management.rs#L523).
- `drasi_lib::management::ManagementResourceResolver` — trait; [source](../../lib/src/management.rs#L353).
- `drasi_lib::management::ManagementStatus` — struct; [source](../../lib/src/management.rs#L577).
- `drasi_lib::management::NoManagementResources` — struct; [source](../../lib/src/management.rs#L500).
- `drasi_lib::management::UnsupportedDesiredInstanceVersion` — struct; [source](../../lib/src/management.rs#L124).
- `drasi_lib::management::UnsupportedResourceEntry` — struct; [source](../../lib/src/management.rs#L469).
- `drasi_lib::management::apply::ApplyMode` — enum; [source](../../lib/src/management/apply.rs#L29).
- `drasi_lib::management::apply::ApplyOptions` — struct; [source](../../lib/src/management/apply.rs#L40).
- `drasi_lib::management::apply::ApplyOutcome` — struct; [source](../../lib/src/management/apply.rs#L55).
- `drasi_lib::management::apply::DefinitionRequest` — enum; [source](../../lib/src/management/apply.rs#L115).
- `drasi_lib::management::apply::PermanentValues` — enum; [source](../../lib/src/management/apply.rs#L89).
- `drasi_lib::management::authoring::ConfigurationRequest` — struct; [source](../../lib/src/management/authoring.rs#L21).
- `drasi_lib::management::authoring::NewComponentDefinition` — enum; [source](../../lib/src/management/authoring.rs#L8).
- `drasi_lib::management::change_source::ConfigurationChangesSource` — struct; [source](../../lib/src/management/change_source.rs#L240).
- `drasi_lib::management::change_source::ConfigurationChangesSourceFactory` — struct; [source](../../lib/src/management/change_source.rs#L404).
- `drasi_lib::management::change_source::ConfigurationJournal` — struct; [source](../../lib/src/management/change_source.rs#L50).
- `drasi_lib::management::change_source::Output` — struct; [source](../../lib/src/management/change_source.rs#L104).
- `drasi_lib::management::creation::ManagedCreationCheck` — struct; [source](../../lib/src/management/creation.rs#L127).
- `drasi_lib::management::hosted::HostChange` — struct; [source](../../lib/src/management/hosted.rs#L25).
- `drasi_lib::management::intents::MutationIntent` — enum; [source](../../lib/src/management/intents.rs#L42); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::management::isolation::IsolatedShare` — struct; [source](../../lib/src/management/isolation.rs#L35).
- `drasi_lib::management::isolation::IsolationHost` — trait; [source](../../lib/src/management/isolation.rs#L65).
- `drasi_lib::management::journal::StoredConfiguration` — struct; [source](../../lib/src/management/journal.rs#L403).
- `drasi_lib::management::memory::MemoryConfigStore` — struct; [source](../../lib/src/management/memory.rs#L27).
- `drasi_lib::management::memory::Session` — struct; [source](../../lib/src/management/memory.rs#L54).
- `drasi_lib::management::memory::State` — struct; [source](../../lib/src/management/memory.rs#L46).
- `drasi_lib::management::pruning::Inputs` — struct; [source](../../lib/src/management/pruning.rs#L727).
- `drasi_lib::management::pruning::KeptReason` — enum; [source](../../lib/src/management/pruning.rs#L232).
- `drasi_lib::management::pruning::LiveOwners` — struct; [source](../../lib/src/management/pruning.rs#L249).
- `drasi_lib::management::pruning::Orphan` — struct; [source](../../lib/src/management/pruning.rs#L175).
- `drasi_lib::management::pruning::OrphanLocation` — enum; [source](../../lib/src/management/pruning.rs#L187).
- `drasi_lib::management::pruning::OrphanOutcome` — enum; [source](../../lib/src/management/pruning.rs#L210).
- `drasi_lib::management::pruning::OwnerRecord` — struct; [source](../../lib/src/management/pruning.rs#L242).
- `drasi_lib::management::pruning::Pruner` — struct; [source](../../lib/src/management/pruning.rs#L338).
- `drasi_lib::management::pruning::PruningContext` — struct; [source](../../lib/src/management/pruning.rs#L321).
- `drasi_lib::management::pruning::PruningPhase` — enum; [source](../../lib/src/management/pruning.rs#L131).
- `drasi_lib::management::pruning::PruningStatus` — struct; [source](../../lib/src/management/pruning.rs#L95).
- `drasi_lib::management::pruning::Reach` — struct; [source](../../lib/src/management/pruning.rs#L302).
- `drasi_lib::management::pruning::Store` — struct; [source](../../lib/src/management/pruning.rs#L294).
- `drasi_lib::management::pruning::StoreListing` — enum; [source](../../lib/src/management/pruning.rs#L155).
- `drasi_lib::management::pruning::Tasks` — struct; [source](../../lib/src/management/pruning.rs#L347).
- `drasi_lib::management::pruning::Work` — enum; [source](../../lib/src/management/pruning.rs#L309).
- `drasi_lib::management::record::AuthoredInput` — struct; [source](../../lib/src/management/record.rs#L324).
- `drasi_lib::management::record::ComponentBindings` — struct; [source](../../lib/src/management/record.rs#L288).
- `drasi_lib::management::record::ComponentRecord` — struct; [source](../../lib/src/management/record.rs#L219).
- `drasi_lib::management::record::ConfigurationRecord` — struct; [source](../../lib/src/management/record.rs#L59).
- `drasi_lib::management::record::GeneratedFor` — struct; [source](../../lib/src/management/record.rs#L343).
- `drasi_lib::management::record::IdentityBinding` — enum; [source](../../lib/src/management/record.rs#L334).
- `drasi_lib::management::record::ReferenceAddress` — enum; [source](../../lib/src/management/record.rs#L437).
- `drasi_lib::management::record::ReferenceSite` — struct; [source](../../lib/src/management/record.rs#L393).
- `drasi_lib::management::record::ResourceOrigin` — enum; [source](../../lib/src/management/record.rs#L353).
- `drasi_lib::management::record::ResourceSetting` — enum; [source](../../lib/src/management/record.rs#L498).
- `drasi_lib::management::references::Piece` — enum; [source](../../lib/src/management/references.rs#L101).
- `drasi_lib::management::references::Resolution` — struct; [source](../../lib/src/management/references.rs#L447).
- `drasi_lib::management::references::Run` — struct; [source](../../lib/src/management/references.rs#L33).
- `drasi_lib::management::runtime::ApplicationStores` — type alias; [source](../../lib/src/management/runtime.rs#L258).
- `drasi_lib::management::runtime::AuthoringOperation` — enum; [source](../../lib/src/management/runtime.rs#L36).
- `drasi_lib::management::runtime::CloseProgress` — enum; [source](../../lib/src/management/runtime.rs#L171).
- `drasi_lib::management::runtime::Command` — enum; [source](../../lib/src/management/runtime.rs#L75).
- `drasi_lib::management::runtime::DefinitionContext` — struct; [source](../../lib/src/management/runtime.rs#L154).
- `drasi_lib::management::runtime::GraphObjects` — struct; [source](../../lib/src/management/runtime.rs#L263).
- `drasi_lib::management::runtime::ManagedResource` — struct; [source](../../lib/src/management/runtime.rs#L244).
- `drasi_lib::management::runtime::Management` — struct; [source](../../lib/src/management/runtime.rs#L134).
- `drasi_lib::management::runtime::ManagementTask` — struct; [source](../../lib/src/management/runtime.rs#L165).
- `drasi_lib::management::runtime::apply::Prepared` — struct; [source](../../lib/src/management/runtime/apply.rs#L13).
- `drasi_lib::management::runtime::driver::Driver` — struct; [source](../../lib/src/management/runtime/driver.rs#L12).
- `drasi_lib::management::runtime::driver::PendingRealization` — struct; [source](../../lib/src/management/runtime/driver.rs#L62).
- `drasi_lib::management::runtime::update_planning::Plans` — struct; [source](../../lib/src/management/runtime/update_planning.rs#L89).
- `drasi_lib::management::seed::Opened` — struct; [source](../../lib/src/management/seed.rs#L57).
- `drasi_lib::management::seed::Seed` — struct; [source](../../lib/src/management/seed.rs#L41).
- `drasi_lib::management::seed::SeedOutcome` — enum; [source](../../lib/src/management/seed.rs#L20).
- `drasi_lib::management::store::AcceptanceReceipt` — struct; [source](../../lib/src/management/store.rs#L82).
- `drasi_lib::management::store::AcceptedComponentCreation` — struct; [source](../../lib/src/management/store.rs#L117).
- `drasi_lib::management::store::AcceptedComponentIdentity` — struct; [source](../../lib/src/management/store.rs#L129).
- `drasi_lib::management::store::CommittedConfiguration` — struct; [source](../../lib/src/management/store.rs#L61).
- `drasi_lib::management::store::ComponentIdAllocation` — struct; [source](../../lib/src/management/store.rs#L139).
- `drasi_lib::management::store::ConfigurationSeed` — type alias; [source](../../lib/src/management/store.rs#L252).
- `drasi_lib::management::store::ConfigurationSession` — trait; [source](../../lib/src/management/store.rs#L275).
- `drasi_lib::management::store::ConfigurationSnapshotSummary` — struct; [source](../../lib/src/management/store.rs#L149).
- `drasi_lib::management::store::ConfigurationStore` — trait; [source](../../lib/src/management/store.rs#L257).
- `drasi_lib::management::store::InitialConfiguration` — struct; [source](../../lib/src/management/store.rs#L209).
- `drasi_lib::management::store::ManagementError` — enum; [source](../../lib/src/management/store.rs#L159).
- `drasi_lib::management::store::StoreFacts` — struct; [source](../../lib/src/management/store.rs#L19).
- `drasi_lib::management::temporary::TemporaryArea` — struct; [source](../../lib/src/management/temporary.rs#L22).
- `drasi_lib::management::temporary::TemporaryStores` — struct; [source](../../lib/src/management/temporary.rs#L127).
- `drasi_lib::management::transitions::PreparedRecoveryTransition` — struct; [source](../../lib/src/management/transitions.rs#L120).
- `drasi_lib::management::transitions::RecoveryRetirementAuthorization` — struct; [source](../../lib/src/management/transitions.rs#L28).
- `drasi_lib::management::transitions::RecoveryTransitionRequired` — struct; [source](../../lib/src/management/transitions.rs#L10).
- `drasi_lib::management::updates::AcceptedComponentUpdate` — struct; [source](../../lib/src/management/updates.rs#L23).
- `drasi_lib::management::updates::AcceptedDirective` — struct; [source](../../lib/src/management/updates.rs#L85).
- `drasi_lib::management::updates::ComponentUpdateCompletion` — struct; [source](../../lib/src/management/updates.rs#L125).
- `drasi_lib::management::updates::ComponentUpdateDefinition` — enum; [source](../../lib/src/management/updates.rs#L10).
- `drasi_lib::management::updates::DirectiveAction` — enum; [source](../../lib/src/management/updates.rs#L104).
- `drasi_lib::metrics::query_metrics::ContinuousModelOutputMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L167).
- `drasi_lib::metrics::query_metrics::ContinuousModelProgressMetricsSnapshot` — struct; [source](../../lib/src/metrics/query_metrics.rs#L37).
- `drasi_lib::metrics::query_metrics::QueryOperationTimer` — struct; [source](../../lib/src/metrics/query_metrics.rs#L22).
- `drasi_lib::metrics::query_metrics::QueryOutputMetrics` — struct; [source](../../lib/src/metrics/query_metrics.rs#L65).
- `drasi_lib::observability::bootstrap::BootstrapTrace` — struct; [source](../../lib/src/observability/bootstrap.rs#L21).
- `drasi_lib::observability::bootstrap::CurrentGuard` — struct; [source](../../lib/src/observability/bootstrap.rs#L34).
- `drasi_lib::observability::bootstrap::SnapshotRead` — struct; [source](../../lib/src/observability/bootstrap.rs#L130).
- `drasi_lib::observability::bootstrap::State` — struct; [source](../../lib/src/observability/bootstrap.rs#L16).
- `drasi_lib::observability::component_log::ComponentLogBinding` — struct; [source](../../lib/src/observability/component_log.rs#L275).
- `drasi_lib::observability::component_log::ComponentLogChannel` — struct; [source](../../lib/src/observability/component_log.rs#L221).
- `drasi_lib::observability::component_log::ComponentLogKey` — struct; [source](../../lib/src/observability/component_log.rs#L75).
- `drasi_lib::observability::component_log::ComponentLogRegistry` — struct; [source](../../lib/src/observability/component_log.rs#L261).
- `drasi_lib::observability::component_log::LogLevel` — enum; [source](../../lib/src/observability/component_log.rs#L119).
- `drasi_lib::observability::component_log::LogMessage` — struct; [source](../../lib/src/observability/component_log.rs#L163).
- `drasi_lib::observability::component_log::LogMetadata` — struct; [source](../../lib/src/observability/component_log.rs#L149).
- `drasi_lib::observability::detail_metrics::QueryMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L36).
- `drasi_lib::observability::detail_metrics::QueryPhase` — enum; [source](../../lib/src/observability/detail_metrics.rs#L12).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptionMetrics` — struct; [source](../../lib/src/observability/detail_metrics.rs#L162).
- `drasi_lib::observability::detail_metrics::ReactionSubscriptions` — type alias; [source](../../lib/src/observability/detail_metrics.rs#L203).
- `drasi_lib::observability::event_history::ComponentEventChannel` — struct; [source](../../lib/src/observability/event_history.rs#L35).
- `drasi_lib::observability::event_history::ComponentEventHistory` — struct; [source](../../lib/src/observability/event_history.rs#L83).
- `drasi_lib::observability::handled_branch::HandledBranchObservation` — struct; [source](../../lib/src/observability/handled_branch.rs#L16).
- `drasi_lib::observability::log_runtime::Command` — enum; [source](../../lib/src/observability/log_runtime.rs#L138).
- `drasi_lib::observability::log_runtime::ComponentLogRuntime` — struct; [source](../../lib/src/observability/log_runtime.rs#L226).
- `drasi_lib::observability::log_runtime::FilterError` — type alias; [source](../../lib/src/observability/log_runtime.rs#L21).
- `drasi_lib::observability::log_runtime::LogCaptureLosses` — struct; [source](../../lib/src/observability/log_runtime.rs#L144).
- `drasi_lib::observability::log_runtime::LogPolicy` — struct; [source](../../lib/src/observability/log_runtime.rs#L57).
- `drasi_lib::observability::log_runtime::LoggingError` — enum; [source](../../lib/src/observability/log_runtime.rs#L26).
- `drasi_lib::observability::log_runtime::LoggingResult` — type alias; [source](../../lib/src/observability/log_runtime.rs#L55).
- `drasi_lib::observability::log_runtime::RuntimeInner` — struct; [source](../../lib/src/observability/log_runtime.rs#L150).
- `drasi_lib::observability::operations::BindingState` — struct; [source](../../lib/src/observability/operations.rs#L262).
- `drasi_lib::observability::operations::ComponentObservations` — struct; [source](../../lib/src/observability/operations.rs#L244).
- `drasi_lib::observability::operations::CurrentGuard` — struct; [source](../../lib/src/observability/operations.rs#L271).
- `drasi_lib::observability::operations::ObservedOperation` — enum; [source](../../lib/src/observability/operations.rs#L21).
- `drasi_lib::observability::operations::OperationFields` — struct; [source](../../lib/src/observability/operations.rs#L220).
- `drasi_lib::observability::operations::OperationMetrics` — struct; [source](../../lib/src/observability/operations.rs#L237).
- `drasi_lib::observability::operations::OperationObservation` — struct; [source](../../lib/src/observability/operations.rs#L1057).
- `drasi_lib::observability::operations::QueryProcessingPhase` — enum; [source](../../lib/src/observability/operations.rs#L50).
- `drasi_lib::observability::plugin_spans::<local@305>::Exit` — struct; [source](../../lib/src/observability/plugin_spans.rs#L305).
- `drasi_lib::observability::plugin_spans::<local@342>::Processing` — struct; [source](../../lib/src/observability/plugin_spans.rs#L342).
- `drasi_lib::observability::plugin_spans::Owner` — struct; [source](../../lib/src/observability/plugin_spans.rs#L94).
- `drasi_lib::observability::plugin_spans::Pending` — struct; [source](../../lib/src/observability/plugin_spans.rs#L72).
- `drasi_lib::observability::plugin_spans::PluginSpanCollector` — struct; [source](../../lib/src/observability/plugin_spans.rs#L112).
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
- `drasi_lib::observability::telemetry::ComponentNames` — struct; [source](../../lib/src/observability/telemetry.rs#L193).
- `drasi_lib::observability::telemetry::GraphTelemetry` — struct; [source](../../lib/src/observability/telemetry.rs#L178).
- `drasi_lib::observability::telemetry::RuntimeObservability` — struct; [source](../../lib/src/observability/telemetry.rs#L24).
- `drasi_lib::observability::telemetry::TelemetryOptions` — struct; [source](../../lib/src/observability/telemetry.rs#L30).
- `drasi_lib::observability::tracing_layer::ComponentInfo` — struct; [source](../../lib/src/observability/tracing_layer.rs#L212).
- `drasi_lib::observability::tracing_layer::ComponentInfoVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L238).
- `drasi_lib::observability::tracing_layer::ComponentLogFilter` — struct; [source](../../lib/src/observability/tracing_layer.rs#L79).
- `drasi_lib::observability::tracing_layer::ComponentLogLayer` — struct; [source](../../lib/src/observability/tracing_layer.rs#L62).
- `drasi_lib::observability::tracing_layer::ComponentSpanContext` — enum; [source](../../lib/src/observability/tracing_layer.rs#L220).
- `drasi_lib::observability::tracing_layer::MessageVisitor` — struct; [source](../../lib/src/observability/tracing_layer.rs#L296).
- `drasi_lib::observability::worker::InputProgress` — struct; [source](../../lib/src/observability/worker.rs#L207).
- `drasi_lib::observability::worker::ReactionInput` — struct; [source](../../lib/src/observability/worker.rs#L214).
- `drasi_lib::observability::worker::ReactionWork` — struct; [source](../../lib/src/observability/worker.rs#L153).
- `drasi_lib::observability::worker::WorkerObservation` — struct; [source](../../lib/src/observability/worker.rs#L144).
- `drasi_lib::observability::worker::WorkerTelemetry` — struct; [source](../../lib/src/observability/worker.rs#L17).
- `drasi_lib::queries::label_extractor::DefaultQueryConfig` — struct; [source](../../lib/src/queries/label_extractor.rs#L29).
- `drasi_lib::queries::label_extractor::LabelExtractor` — struct; [source](../../lib/src/queries/label_extractor.rs#L47).
- `drasi_lib::queries::label_extractor::QueryLabels` — struct; [source](../../lib/src/queries/label_extractor.rs#L140).
- `drasi_lib::queries::traits::Query` — trait; [source](../../lib/src/queries/traits.rs#L25).
- `drasi_lib::state_stores::config::StateStoreRef` — enum; [source](../../lib/src/state_stores/config.rs#L30).
- `drasi_lib::state_stores::config::StateStoreSpec` — enum; [source](../../lib/src/state_stores/config.rs#L17).
- `drasi_lib::state_stores::registered::StateStores` — struct; [source](../../lib/src/state_stores/registered.rs#L31).
- `drasi_lib::state_stores::registered::UnknownStateStore` — struct; [source](../../lib/src/state_stores/registered.rs#L21).
- `drasi_lib::test_support::BuildWithQueries` — trait; [source](../../lib/src/test_support.rs#L39); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::ControlInner` — struct; [source](../../lib/src/test_support.rs#L96); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::ControlState` — struct; [source](../../lib/src/test_support.rs#L106); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::DrainReport` — struct; [source](../../lib/src/test_support.rs#L67); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::FailureObserver` — struct; [source](../../lib/src/test_support.rs#L310); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::PendingRequest` — struct; [source](../../lib/src/test_support.rs#L305); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestControl` — struct; [source](../../lib/src/test_support.rs#L86); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::QueryTestSession` — struct; [source](../../lib/src/test_support.rs#L359); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::<local@114>::Links` — type alias; [source](../../lib/src/test_support/reconciliation.rs#L114); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::CommittedPlan` — struct; [source](../../lib/src/test_support/reconciliation.rs#L66); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::ComponentOperation` — enum; [source](../../lib/src/test_support/reconciliation.rs#L51); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::Recording` — struct; [source](../../lib/src/test_support/reconciliation.rs#L187); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::Step` — enum; [source](../../lib/src/test_support/reconciliation.rs#L28); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::Steps` — type alias; [source](../../lib/src/test_support/reconciliation.rs#L183); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::checks::Correspondence` — struct; [source](../../lib/src/test_support/reconciliation/checks.rs#L87); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::checks::Internal` — enum; [source](../../lib/src/test_support/reconciliation/checks.rs#L68); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::checks::Rule` — enum; [source](../../lib/src/test_support/reconciliation/checks.rs#L466); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::checks::Transition` — struct; [source](../../lib/src/test_support/reconciliation/checks.rs#L50); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::checks::Violation` — struct; [source](../../lib/src/test_support/reconciliation/checks.rs#L457); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::harness::Checked` — struct; [source](../../lib/src/test_support/reconciliation/harness.rs#L21); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::reconciliation::harness::Refused` — struct; [source](../../lib/src/test_support/reconciliation/harness.rs#L34); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::Elements` — type alias; [source](../../lib/src/test_support/results.rs#L31); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::QueryResults` — struct; [source](../../lib/src/test_support/results.rs#L559); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::ResultsView` — struct; [source](../../lib/src/test_support/results.rs#L69); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::Shared` — struct; [source](../../lib/src/test_support/results.rs#L64); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::State` — struct; [source](../../lib/src/test_support/results.rs#L57); conditional: `cfg (feature = "test-support")`.
- `drasi_lib::test_support::results::ViewEvent` — enum; [source](../../lib/src/test_support/results.rs#L34); conditional: `cfg (feature = "test-support")`.
- `drasi_query_common::configuration::QueryExecutionSettingsExt` — trait; [source](../../components/query-common/src/configuration.rs#L149).
- `drasi_query_common::configuration::QueryInputScopes` — type alias; [source](../../components/query-common/src/configuration.rs#L241).
- `drasi_query_common::configuration::SourceTransactionFields` — struct; [source](../../components/query-common/src/configuration.rs#L53).
- `drasi_query_common::definition::ContinuousQueryDefinition` — struct; [source](../../components/query-common/src/definition.rs#L23).
- `drasi_query_common::execution::PreparedQueryInput` — struct; [source](../../components/query-common/src/execution.rs#L20).
- `drasi_query_common::execution::QueryOperation` — struct; [source](../../components/query-common/src/execution.rs#L69).
- `drasi_query_common::publication::QueryPublicationCheckpoint` — enum; [source](../../components/query-common/src/publication.rs#L12).
- `drasi_query_common::publication::QueryResetMarker` — struct; [source](../../components/query-common/src/publication.rs#L49).
- `drasi_query_common::query_output::QueryOutputProvider` — struct; [source](../../components/query-common/src/query_output.rs#L32).
- `drasi_query_common::query_output::ReadResult` — type alias; [source](../../components/query-common/src/query_output.rs#L27).
- `drasi_query_common::query_state::QueryOutputHead` — struct; [source](../../components/query-common/src/query_state.rs#L418).
- `drasi_query_common::query_state::QueryOutputOwner` — struct; [source](../../components/query-common/src/query_state.rs#L269).
- `drasi_query_common::query_state::QueryOutputState` — struct; [source](../../components/query-common/src/query_state.rs#L34).
- `drasi_query_common::query_state::QueryPublicationGuard` — struct; [source](../../components/query-common/src/query_state.rs#L520).
- `drasi_query_common::query_state::QueryResults` — struct; [source](../../components/query-common/src/query_state.rs#L256).

## Namespace LOC inventory

The interactive companion colors these same **exclusive** namespace totals. Child namespaces are not double-counted.

| Namespace | Code lines | Named types |
|---|---:|---:|
| `drasi_contracts` | 98 | 0 |
| `drasi_contracts::bootstrap` | 93 | 6 |
| `drasi_contracts::bootstrap::session` | 532 | 11 |
| `drasi_contracts::bootstrap::snapshot_reader` | 10 | 1 |
| `drasi_contracts::component` | 15 | 0 |
| `drasi_contracts::component::capability` | 742 | 10 |
| `drasi_contracts::component::compatibility` | 291 | 4 |
| `drasi_contracts::component::configuration_constraint` | 326 | 2 |
| `drasi_contracts::component::configuration_refusal` | 87 | 2 |
| `drasi_contracts::component::configuration_value` | 101 | 1 |
| `drasi_contracts::component::description` | 700 | 16 |
| `drasi_contracts::component::failure_kind` | 101 | 2 |
| `drasi_contracts::component::fingerprint` | 155 | 4 |
| `drasi_contracts::component::identity` | 77 | 3 |
| `drasi_contracts::component::kind` | 341 | 5 |
| `drasi_contracts::component::lifecycle` | 322 | 10 |
| `drasi_contracts::component::owned_state` | 23 | 2 |
| `drasi_contracts::component::reference` | 39 | 1 |
| `drasi_contracts::component::state` | 75 | 3 |
| `drasi_contracts::component::update` | 24 | 3 |
| `drasi_contracts::configuration_change` | 509 | 25 |
| `drasi_contracts::configuration_change::publication` | 298 | 2 |
| `drasi_contracts::data` | 503 | 20 |
| `drasi_contracts::data::element_image` | 175 | 2 |
| `drasi_contracts::data::element_patch` | 156 | 3 |
| `drasi_contracts::data::graph_view` | 703 | 12 |
| `drasi_contracts::data::table_key` | 7 | 1 |
| `drasi_contracts::definition` | 527 | 30 |
| `drasi_contracts::definition::entries` | 382 | 31 |
| `drasi_contracts::definition::markers` | 94 | 4 |
| `drasi_contracts::definition::schema` | 118 | 0 |
| `drasi_contracts::definition::setting` | 69 | 1 |
| `drasi_contracts::definition::written` | 87 | 1 |
| `drasi_contracts::delivery` | 425 | 9 |
| `drasi_contracts::delivery::failure` | 99 | 3 |
| `drasi_contracts::error` | 140 | 3 |
| `drasi_contracts::graph` | 8 | 0 |
| `drasi_contracts::graph::admission` | 89 | 5 |
| `drasi_contracts::graph::exchange` | 201 | 7 |
| `drasi_contracts::graph::input_position` | 33 | 2 |
| `drasi_contracts::graph::port_formats` | 210 | 4 |
| `drasi_contracts::graph::ports` | 353 | 9 |
| `drasi_contracts::graph::primary_ports` | 81 | 1 |
| `drasi_contracts::graph::producer_identity` | 311 | 3 |
| `drasi_contracts::graph::scheduling` | 174 | 9 |
| `drasi_contracts::internal` | 2 | 0 |
| `drasi_contracts::internal::change` | 80 | 3 |
| `drasi_contracts::internal::change::context` | 27 | 0 |
| `drasi_contracts::internal::typed_change` | 627 | 22 |
| `drasi_contracts::internal::typed_change::adapters` | 677 | 2 |
| `drasi_contracts::internal::typed_change::canonical` | 623 | 3 |
| `drasi_contracts::output` | 3 | 0 |
| `drasi_contracts::output::follow` | 309 | 10 |
| `drasi_contracts::output::identity` | 254 | 3 |
| `drasi_contracts::output::read` | 590 | 17 |
| `drasi_contracts::query` | 6 | 0 |
| `drasi_contracts::query::configuration` | 143 | 5 |
| `drasi_contracts::query::identity` | 157 | 3 |
| `drasi_contracts::query::joins` | 54 | 2 |
| `drasi_contracts::query::read` | 126 | 4 |
| `drasi_contracts::query::recovery` | 113 | 8 |
| `drasi_contracts::query::snapshot` | 8 | 1 |
| `drasi_contracts::resources` | 158 | 2 |
| `drasi_contracts::resources::providers` | 68 | 2 |
| `drasi_contracts::resources::qos` | 57 | 4 |
| `drasi_contracts::resources::services` | 49 | 4 |
| `drasi_contracts::runtime` | 3 | 0 |
| `drasi_contracts::runtime::pause` | 207 | 4 |
| `drasi_contracts::runtime::reconnect` | 227 | 6 |
| `drasi_contracts::runtime::workers` | 333 | 6 |
| `drasi_contracts::runtime::workers::snapshot` | 144 | 2 |
| `drasi_contracts::runtime::workers::stop` | 71 | 3 |
| `drasi_contracts::secret` | 30 | 1 |
| `drasi_contracts::source` | 4 | 0 |
| `drasi_contracts::source::failure` | 66 | 1 |
| `drasi_contracts::source::progress` | 113 | 5 |
| `drasi_contracts::source::schema` | 6 | 1 |
| `drasi_contracts::source::transaction` | 719 | 16 |
| `drasi_contracts::source::transaction::hex` | 35 | 0 |
| `drasi_contracts::telemetry` | 572 | 13 |
| `drasi_contracts::telemetry::catalogue` | 223 | 5 |
| `drasi_contracts::telemetry::catalogue::metric_names` | 26 | 0 |
| `drasi_contracts::telemetry::execution` | 265 | 4 |
| `drasi_contracts::telemetry::execution_scope` | 271 | 6 |
| `drasi_contracts::telemetry::facade` | 151 | 4 |
| `drasi_contracts::telemetry::handled_branch` | 496 | 15 |
| `drasi_contracts::telemetry::lifetime` | 200 | 8 |
| `drasi_contracts::telemetry::otel` | 167 | 3 |
| `drasi_contracts::telemetry::otel_completed` | 230 | 2 |
| `drasi_contracts::telemetry::plugin` | 145 | 4 |
| `drasi_contracts::telemetry::query` | 107 | 7 |
| `drasi_contracts::telemetry::records` | 527 | 21 |
| `drasi_contracts::telemetry::registration` | 333 | 7 |
| `drasi_contracts::telemetry::scoped_metrics` | 378 | 12 |
| `drasi_contracts::wire` | 6 | 0 |
| `drasi_contracts::wire::binary_codec` | 624 | 15 |
| `drasi_contracts::wire::codec` | 475 | 13 |
| `drasi_contracts::wire::component_data` | 137 | 6 |
| `drasi_contracts::wire::envelope` | 369 | 9 |
| `drasi_contracts::wire::graph_codec` | 690 | 7 |
| `drasi_contracts::wire::graph_codec::result_change` | 115 | 1 |
| `drasi_contracts::wire::graph_codec::result_node` | 203 | 4 |
| `drasi_contracts::wire::query_codec` | 854 | 11 |
| `drasi_core` | 24 | 0 |
| `drasi_core::evaluation` | 12 | 0 |
| `drasi_core::evaluation::context` | 157 | 3 |
| `drasi_core::evaluation::expressions` | 405 | 1 |
| `drasi_core::evaluation::expressions::binary` | 165 | 1 |
| `drasi_core::evaluation::expressions::binary::arithmetic` | 242 | 0 |
| `drasi_core::evaluation::expressions::binary::comparison` | 592 | 0 |
| `drasi_core::evaluation::expressions::binary::list` | 97 | 0 |
| `drasi_core::evaluation::expressions::binary::string` | 28 | 0 |
| `drasi_core::evaluation::expressions::unary` | 527 | 0 |
| `drasi_core::evaluation::functions` | 132 | 6 |
| `drasi_core::evaluation::functions::aggregation` | 45 | 2 |
| `drasi_core::evaluation::functions::aggregation::avg` | 178 | 1 |
| `drasi_core::evaluation::functions::aggregation::collect` | 84 | 1 |
| `drasi_core::evaluation::functions::aggregation::count` | 87 | 1 |
| `drasi_core::evaluation::functions::aggregation::extremum` | 248 | 3 |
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
| `drasi_core::evaluation::functions::future` | 89 | 1 |
| `drasi_core::evaluation::functions::future::awaiting` | 23 | 1 |
| `drasi_core::evaluation::functions::future::future_element` | 88 | 1 |
| `drasi_core::evaluation::functions::future::previous_distinct_value` | 47 | 1 |
| `drasi_core::evaluation::functions::future::previous_state` | 111 | 2 |
| `drasi_core::evaluation::functions::future::previous_value` | 44 | 1 |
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
| `drasi_core::evaluation::functions::temporal_duration` | 10 | 0 |
| `drasi_core::evaluation::functions::temporal_duration::between` | 430 | 1 |
| `drasi_core::evaluation::functions::temporal_duration::duration` | 272 | 1 |
| `drasi_core::evaluation::functions::temporal_duration::in_days` | 43 | 1 |
| `drasi_core::evaluation::functions::temporal_duration::in_months` | 153 | 1 |
| `drasi_core::evaluation::functions::temporal_duration::in_seconds` | 54 | 1 |
| `drasi_core::evaluation::functions::temporal_instant` | 37 | 0 |
| `drasi_core::evaluation::functions::temporal_instant::clock` | 78 | 3 |
| `drasi_core::evaluation::functions::temporal_instant::components` | 212 | 0 |
| `drasi_core::evaluation::functions::temporal_instant::date` | 60 | 1 |
| `drasi_core::evaluation::functions::temporal_instant::date_time` | 194 | 1 |
| `drasi_core::evaluation::functions::temporal_instant::local_date_time` | 121 | 1 |
| `drasi_core::evaluation::functions::temporal_instant::local_time` | 60 | 1 |
| `drasi_core::evaluation::functions::temporal_instant::parse` | 289 | 0 |
| `drasi_core::evaluation::functions::temporal_instant::time` | 134 | 1 |
| `drasi_core::evaluation::functions::temporal_instant::truncate` | 785 | 1 |
| `drasi_core::evaluation::functions::text` | 22 | 0 |
| `drasi_core::evaluation::functions::text::left` | 44 | 1 |
| `drasi_core::evaluation::functions::text::random_uuid` | 21 | 1 |
| `drasi_core::evaluation::functions::text::replace` | 43 | 1 |
| `drasi_core::evaluation::functions::text::reverse` | 30 | 1 |
| `drasi_core::evaluation::functions::text::right` | 45 | 1 |
| `drasi_core::evaluation::functions::text::split` | 60 | 1 |
| `drasi_core::evaluation::functions::text::substring` | 94 | 1 |
| `drasi_core::evaluation::functions::text::to_lower` | 25 | 1 |
| `drasi_core::evaluation::functions::text::to_string` | 73 | 2 |
| `drasi_core::evaluation::functions::text::to_upper` | 25 | 1 |
| `drasi_core::evaluation::functions::text::trim` | 65 | 3 |
| `drasi_core::evaluation::functions::trigonometric` | 23 | 5 |
| `drasi_core::evaluation::functions::trigonometric::pi` | 22 | 1 |
| `drasi_core::evaluation::functions::unary_float` | 49 | 0 |
| `drasi_core::evaluation::instant_query_clock` | 28 | 1 |
| `drasi_core::evaluation::parts` | 757 | 1 |
| `drasi_core::evaluation::temporal_constants` | 1 | 0 |
| `drasi_core::evaluation::variable_value` | 1 | 0 |
| `drasi_core::graph` | 59 | 3 |
| `drasi_core::graph::group_outbox` | 90 | 1 |
| `drasi_core::graph::indexes` | 237 | 7 |
| `drasi_core::graph::io_scope` | 182 | 6 |
| `drasi_core::graph::observation` | 47 | 3 |
| `drasi_core::graph::operation` | 368 | 4 |
| `drasi_core::graph::query_adapter` | 407 | 3 |
| `drasi_core::graph::scoped_index` | 311 | 1 |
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
| `drasi_core::interface::index_backend` | 46 | 2 |
| `drasi_core::interface::query_clock` | 5 | 1 |
| `drasi_core::middleware` | 135 | 5 |
| `drasi_core::models` | 1 | 0 |
| `drasi_core::path_solver` | 460 | 4 |
| `drasi_core::path_solver::match_path` | 1 | 0 |
| `drasi_core::path_solver::solution` | 152 | 2 |
| `drasi_core::query` | 13 | 0 |
| `drasi_core::query::auto_future_queue_consumer` | 65 | 1 |
| `drasi_core::query::continuous_query` | 200 | 2 |
| `drasi_core::query::evaluator` | 898 | 5 |
| `drasi_core::query::query_builder` | 229 | 1 |
| `drasi_core::query::transaction_projection` | 178 | 2 |
| `drasi_core_types` | 27 | 0 |
| `drasi_core_types::component_identity` | 200 | 4 |
| `drasi_core_types::data_value` | 471 | 5 |
| `drasi_core_types::evaluation` | 169 | 3 |
| `drasi_core_types::evaluation::context` | 3 | 0 |
| `drasi_core_types::evaluation::temporal_constants` | 22 | 0 |
| `drasi_core_types::evaluation::variable_value` | 403 | 3 |
| `drasi_core_types::evaluation::variable_value::de` | 19 | 0 |
| `drasi_core_types::evaluation::variable_value::duration` | 52 | 1 |
| `drasi_core_types::evaluation::variable_value::float` | 180 | 2 |
| `drasi_core_types::evaluation::variable_value::from` | 169 | 0 |
| `drasi_core_types::evaluation::variable_value::index` | 111 | 2 |
| `drasi_core_types::evaluation::variable_value::index::private` | 7 | 1 |
| `drasi_core_types::evaluation::variable_value::integer` | 225 | 3 |
| `drasi_core_types::evaluation::variable_value::partial_eq` | 313 | 0 |
| `drasi_core_types::evaluation::variable_value::ser` | 60 | 0 |
| `drasi_core_types::evaluation::variable_value::zoned_datetime` | 116 | 1 |
| `drasi_core_types::evaluation::variable_value::zoned_time` | 35 | 1 |
| `drasi_core_types::interface` | 87 | 1 |
| `drasi_core_types::interface::checkpoint` | 14 | 1 |
| `drasi_core_types::interface::checkpoint_store` | 58 | 1 |
| `drasi_core_types::interface::durability` | 57 | 4 |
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
| `drasi_core_types::models` | 95 | 4 |
| `drasi_core_types::models::change_ordering` | 7 | 1 |
| `drasi_core_types::models::element` | 190 | 5 |
| `drasi_core_types::models::element_value` | 419 | 3 |
| `drasi_core_types::models::element_value::float_image` | 42 | 2 |
| `drasi_core_types::models::source_change` | 100 | 2 |
| `drasi_core_types::models::timestamp_range` | 39 | 2 |
| `drasi_core_types::profiling` | 103 | 1 |
| `drasi_core_types::query` | 78 | 2 |
| `drasi_core_types::query::match_path` | 232 | 3 |
| `drasi_core_types::schema` | 181 | 8 |
| `drasi_core_types::storage_identity` | 230 | 4 |
| `drasi_core_types::sync` | 81 | 3 |
| `drasi_lib` | 70 | 0 |
| `drasi_lib::application` | 13 | 0 |
| `drasi_lib::application::bootstrap` | 154 | 2 |
| `drasi_lib::application::constructor` | 310 | 5 |
| `drasi_lib::application::handle` | 100 | 1 |
| `drasi_lib::application::kinds` | 6 | 0 |
| `drasi_lib::application::property_builder` | 46 | 1 |
| `drasi_lib::application::reaction` | 427 | 8 |
| `drasi_lib::application::reaction::starting_state` | 219 | 1 |
| `drasi_lib::application::source` | 256 | 3 |
| `drasi_lib::builder` | 844 | 4 |
| `drasi_lib::builder::entries` | 40 | 1 |
| `drasi_lib::builder::plugins` | 32 | 2 |
| `drasi_lib::channels` | 5 | 0 |
| `drasi_lib::channels::events` | 4 | 0 |
| `drasi_lib::component_events` | 28 | 4 |
| `drasi_lib::component_graph` | 6 | 0 |
| `drasi_lib::component_graph::graph` | 105 | 1 |
| `drasi_lib::component_graph::node` | 53 | 4 |
| `drasi_lib::component_graph::wait` | 45 | 0 |
| `drasi_lib::config` | 22 | 0 |
| `drasi_lib::config::continuous_model` | 96 | 4 |
| `drasi_lib::config::input` | 143 | 3 |
| `drasi_lib::config::recovery` | 8 | 1 |
| `drasi_lib::config::runtime` | 92 | 4 |
| `drasi_lib::config::schema` | 396 | 6 |
| `drasi_lib::config::snapshot` | 51 | 5 |
| `drasi_lib::definition` | 28 | 0 |
| `drasi_lib::definition::compatibility` | 1903 | 6 |
| `drasi_lib::definition::compatibility::host` | 76 | 1 |
| `drasi_lib::definition::compatibility::locate` | 169 | 0 |
| `drasi_lib::definition::compile` | 1787 | 7 |
| `drasi_lib::definition::compile::generated` | 219 | 0 |
| `drasi_lib::definition::compile::inputs` | 1607 | 5 |
| `drasi_lib::definition::compile::isolation` | 456 | 2 |
| `drasi_lib::definition::compile::normal` | 402 | 0 |
| `drasi_lib::definition::compile::predictable` | 326 | 3 |
| `drasi_lib::definition::compile::providers` | 561 | 1 |
| `drasi_lib::definition::compile::recovery` | 174 | 0 |
| `drasi_lib::definition::compile::settings` | 903 | 1 |
| `drasi_lib::definition::compile::slots` | 820 | 1 |
| `drasi_lib::definition::compile::steps` | 342 | 0 |
| `drasi_lib::definition::compile::values` | 634 | 7 |
| `drasi_lib::definition::error` | 131 | 3 |
| `drasi_lib::definition::export` | 1700 | 5 |
| `drasi_lib::definition::fingerprint` | 12 | 0 |
| `drasi_lib::definition::load` | 234 | 2 |
| `drasi_lib::definition::registry` | 112 | 3 |
| `drasi_lib::definition::schema` | 350 | 0 |
| `drasi_lib::definition::settings` | 354 | 1 |
| `drasi_lib::error` | 197 | 7 |
| `drasi_lib::graph` | 264 | 0 |
| `drasi_lib::graph::bootstrap` | 120 | 1 |
| `drasi_lib::graph::bootstrap::component` | 357 | 5 |
| `drasi_lib::graph::bootstrap::composite` | 776 | 13 |
| `drasi_lib::graph::bootstrap::handover` | 70 | 6 |
| `drasi_lib::graph::bootstrap::output` | 275 | 4 |
| `drasi_lib::graph::bootstrap::ports` | 398 | 11 |
| `drasi_lib::graph::bootstrap::provider` | 624 | 1 |
| `drasi_lib::graph::bootstrap::relay` | 231 | 2 |
| `drasi_lib::graph::bootstrap::reply` | 222 | 2 |
| `drasi_lib::graph::bootstrap::serve` | 323 | 1 |
| `drasi_lib::graph::bootstrap::session` | 285 | 3 |
| `drasi_lib::graph::bootstrap::snapshot_server` | 75 | 1 |
| `drasi_lib::graph::bootstrap::window` | 256 | 6 |
| `drasi_lib::graph::component` | 7 | 0 |
| `drasi_lib::graph::component::contract` | 196 | 12 |
| `drasi_lib::graph::component::factories` | 30 | 0 |
| `drasi_lib::graph::component::hooks` | 263 | 7 |
| `drasi_lib::graph::component::lifecycle` | 866 | 44 |
| `drasi_lib::graph::component::owned_state` | 19 | 2 |
| `drasi_lib::graph::component::state` | 243 | 3 |
| `drasi_lib::graph::component::transaction` | 307 | 2 |
| `drasi_lib::graph::continuous_models` | 33 | 0 |
| `drasi_lib::graph::continuous_models::middleware` | 1068 | 6 |
| `drasi_lib::graph::continuous_models::middleware_recovery` | 961 | 9 |
| `drasi_lib::graph::continuous_models::time_merge` | 994 | 13 |
| `drasi_lib::graph::continuous_models::time_merge::factory` | 467 | 3 |
| `drasi_lib::graph::continuous_models::time_merge::recovery` | 399 | 1 |
| `drasi_lib::graph::continuous_models::time_merge::storage` | 149 | 4 |
| `drasi_lib::graph::continuous_models::transaction` | 1311 | 17 |
| `drasi_lib::graph::control` | 795 | 14 |
| `drasi_lib::graph::delivery` | 653 | 11 |
| `drasi_lib::graph::delivery::retirement` | 105 | 4 |
| `drasi_lib::graph::engine` | 583 | 1 |
| `drasi_lib::graph::engine::addition` | 1127 | 4 |
| `drasi_lib::graph::engine::builder` | 833 | 1 |
| `drasi_lib::graph::engine::configuration` | 99 | 2 |
| `drasi_lib::graph::engine::control` | 125 | 1 |
| `drasi_lib::graph::engine::controller` | 81 | 0 |
| `drasi_lib::graph::engine::controller::additions` | 415 | 0 |
| `drasi_lib::graph::engine::controller::command` | 357 | 4 |
| `drasi_lib::graph::engine::controller::compatibility` | 490 | 0 |
| `drasi_lib::graph::engine::controller::completion` | 519 | 0 |
| `drasi_lib::graph::engine::controller::connections` | 208 | 0 |
| `drasi_lib::graph::engine::controller::dependencies` | 494 | 0 |
| `drasi_lib::graph::engine::controller::deploy` | 318 | 0 |
| `drasi_lib::graph::engine::controller::drain` | 530 | 0 |
| `drasi_lib::graph::engine::controller::event_loop` | 991 | 0 |
| `drasi_lib::graph::engine::controller::graph_control` | 414 | 0 |
| `drasi_lib::graph::engine::controller::handle_requests` | 368 | 2 |
| `drasi_lib::graph::engine::controller::instance` | 439 | 4 |
| `drasi_lib::graph::engine::controller::launch` | 1242 | 0 |
| `drasi_lib::graph::engine::controller::observations` | 135 | 0 |
| `drasi_lib::graph::engine::controller::operations` | 252 | 2 |
| `drasi_lib::graph::engine::controller::peers` | 131 | 1 |
| `drasi_lib::graph::engine::controller::reconcile` | 87 | 0 |
| `drasi_lib::graph::engine::controller::reconcile::commit` | 802 | 1 |
| `drasi_lib::graph::engine::controller::reconcile::execute` | 750 | 0 |
| `drasi_lib::graph::engine::controller::reconcile::prepare` | 506 | 2 |
| `drasi_lib::graph::engine::controller::reconcile::preview` | 1491 | 2 |
| `drasi_lib::graph::engine::controller::reconcile::realize` | 490 | 0 |
| `drasi_lib::graph::engine::controller::reconcile::report` | 25 | 1 |
| `drasi_lib::graph::engine::controller::reconcile::validate` | 113 | 0 |
| `drasi_lib::graph::engine::controller::reconcile::waits` | 398 | 0 |
| `drasi_lib::graph::engine::controller::retire` | 113 | 1 |
| `drasi_lib::graph::engine::controller::selection` | 23 | 0 |
| `drasi_lib::graph::engine::controller::shutdown` | 415 | 0 |
| `drasi_lib::graph::engine::controller::start` | 384 | 0 |
| `drasi_lib::graph::engine::controller::states` | 249 | 15 |
| `drasi_lib::graph::engine::controller::stop` | 442 | 0 |
| `drasi_lib::graph::engine::controller::wiring` | 322 | 1 |
| `drasi_lib::graph::engine::edge_delivery` | 783 | 8 |
| `drasi_lib::graph::engine::emissions` | 390 | 3 |
| `drasi_lib::graph::engine::error` | 222 | 3 |
| `drasi_lib::graph::engine::execution` | 357 | 6 |
| `drasi_lib::graph::engine::flow` | 438 | 7 |
| `drasi_lib::graph::engine::identity` | 230 | 1 |
| `drasi_lib::graph::engine::input_progress` | 298 | 4 |
| `drasi_lib::graph::engine::node` | 314 | 1 |
| `drasi_lib::graph::engine::port_progress` | 1176 | 12 |
| `drasi_lib::graph::engine::position_binding` | 183 | 0 |
| `drasi_lib::graph::engine::processing` | 553 | 2 |
| `drasi_lib::graph::engine::reaction_batching` | 722 | 4 |
| `drasi_lib::graph::engine::reaction_delivery` | 184 | 3 |
| `drasi_lib::graph::engine::recovery` | 566 | 1 |
| `drasi_lib::graph::engine::registry` | 351 | 2 |
| `drasi_lib::graph::engine::resource_tasks` | 557 | 6 |
| `drasi_lib::graph::engine::resources` | 463 | 0 |
| `drasi_lib::graph::engine::retirement` | 171 | 2 |
| `drasi_lib::graph::engine::run` | 128 | 1 |
| `drasi_lib::graph::engine::snapshot` | 125 | 6 |
| `drasi_lib::graph::engine::specification` | 1533 | 30 |
| `drasi_lib::graph::engine::state_lane` | 255 | 2 |
| `drasi_lib::graph::engine::topology` | 973 | 8 |
| `drasi_lib::graph::engine::update_plan` | 232 | 1 |
| `drasi_lib::graph::engine::validation` | 299 | 0 |
| `drasi_lib::graph::incarnations` | 16 | 0 |
| `drasi_lib::graph::inspection` | 741 | 8 |
| `drasi_lib::graph::inspection::entities` | 511 | 14 |
| `drasi_lib::graph::inspection::inventory` | 139 | 6 |
| `drasi_lib::graph::instance` | 964 | 13 |
| `drasi_lib::graph::instance::components` | 223 | 3 |
| `drasi_lib::graph::instance::creation` | 106 | 1 |
| `drasi_lib::graph::instance::ops` | 384 | 1 |
| `drasi_lib::graph::output` | 3 | 0 |
| `drasi_lib::graph::output::bindings` | 442 | 8 |
| `drasi_lib::graph::output::catalogue` | 906 | 12 |
| `drasi_lib::graph::output::catalogue::projection` | 187 | 2 |
| `drasi_lib::graph::output::state_transfer` | 207 | 6 |
| `drasi_lib::graph::output::state_transfer::file` | 216 | 3 |
| `drasi_lib::graph::output::state_transfer::lane` | 411 | 10 |
| `drasi_lib::graph::pipe` | 253 | 13 |
| `drasi_lib::graph::pipe::batching` | 80 | 1 |
| `drasi_lib::graph::pipe::bounded` | 498 | 15 |
| `drasi_lib::graph::pipe::broadcast` | 214 | 7 |
| `drasi_lib::graph::pipe::feedback` | 166 | 3 |
| `drasi_lib::graph::pipe::journal_budget` | 67 | 2 |
| `drasi_lib::graph::pipe::metrics` | 54 | 2 |
| `drasi_lib::graph::pipe::ordered_heap` | 171 | 5 |
| `drasi_lib::graph::pipe::qos` | 404 | 9 |
| `drasi_lib::graph::pipe::qos::admission` | 551 | 5 |
| `drasi_lib::graph::pipe::qos::channel` | 370 | 1 |
| `drasi_lib::graph::pipe::qos::config` | 206 | 3 |
| `drasi_lib::graph::pipe::qos::endpoint` | 482 | 9 |
| `drasi_lib::graph::pipe::qos::ingress` | 818 | 9 |
| `drasi_lib::graph::pipe::qos::open` | 525 | 0 |
| `drasi_lib::graph::pipe::qos::publish` | 142 | 0 |
| `drasi_lib::graph::pipe::qos::recovery` | 113 | 1 |
| `drasi_lib::graph::pipe::qos::replay` | 220 | 4 |
| `drasi_lib::graph::pipe::qos::retirement` | 60 | 1 |
| `drasi_lib::graph::pipe::qos::shared` | 675 | 7 |
| `drasi_lib::graph::pipe::qos::state` | 71 | 0 |
| `drasi_lib::graph::pipe::qos::subscriptions` | 168 | 0 |
| `drasi_lib::graph::pipe::ranked` | 435 | 10 |
| `drasi_lib::graph::pipe::retained` | 602 | 14 |
| `drasi_lib::graph::pipe::retained_store` | 932 | 9 |
| `drasi_lib::graph::pipe::shared_storage` | 99 | 1 |
| `drasi_lib::graph::query` | 621 | 2 |
| `drasi_lib::graph::query::api` | 380 | 3 |
| `drasi_lib::graph::query::bootstrap` | 114 | 3 |
| `drasi_lib::graph::query::configuration` | 107 | 2 |
| `drasi_lib::graph::query::construction` | 173 | 4 |
| `drasi_lib::graph::query::pipeline` | 748 | 3 |
| `drasi_lib::graph::query::scheduling` | 367 | 6 |
| `drasi_lib::graph::recovery` | 242 | 10 |
| `drasi_lib::graph::recovery::producer_progress` | 702 | 6 |
| `drasi_lib::graph::recovery::source_progress` | 888 | 9 |
| `drasi_lib::graph::runtime` | 915 | 2 |
| `drasi_lib::graph::runtime::configuration` | 313 | 0 |
| `drasi_lib::graph::runtime::events` | 248 | 3 |
| `drasi_lib::graph::runtime::graph_query` | 127 | 1 |
| `drasi_lib::graph::runtime::graph_query::lifecycle` | 318 | 0 |
| `drasi_lib::graph::runtime::graph_query::update` | 457 | 1 |
| `drasi_lib::graph::runtime::inspection` | 896 | 0 |
| `drasi_lib::graph::runtime::managed` | 136 | 1 |
| `drasi_lib::graph::runtime::query_assembly` | 41 | 0 |
| `drasi_lib::graph::runtime::query_assembly::batch` | 279 | 0 |
| `drasi_lib::graph::runtime::query_assembly::handles` | 122 | 0 |
| `drasi_lib::graph::runtime::query_assembly::inputs` | 181 | 0 |
| `drasi_lib::graph::runtime::query_assembly::update` | 221 | 0 |
| `drasi_lib::graph::runtime::snapshot` | 107 | 0 |
| `drasi_lib::lib_core` | 645 | 4 |
| `drasi_lib::lib_core::component_ops` | 79 | 0 |
| `drasi_lib::lib_core::inspection` | 316 | 1 |
| `drasi_lib::lib_core::ops` | 5 | 0 |
| `drasi_lib::lib_core::ops::continuous_model_ops` | 300 | 0 |
| `drasi_lib::lib_core::ops::graph_ops` | 68 | 0 |
| `drasi_lib::lib_core::ops::metrics_ops` | 38 | 0 |
| `drasi_lib::lib_core::ops::reaction_ops` | 125 | 0 |
| `drasi_lib::lib_core::ops::source_ops` | 133 | 0 |
| `drasi_lib::lib_core::state_guard` | 33 | 1 |
| `drasi_lib::management` | 685 | 11 |
| `drasi_lib::management::apply` | 874 | 5 |
| `drasi_lib::management::authoring` | 28 | 2 |
| `drasi_lib::management::change` | 881 | 0 |
| `drasi_lib::management::change_source` | 452 | 4 |
| `drasi_lib::management::creation` | 123 | 1 |
| `drasi_lib::management::declarations` | 29 | 0 |
| `drasi_lib::management::hosted` | 189 | 1 |
| `drasi_lib::management::intents` | 173 | 1 |
| `drasi_lib::management::isolation` | 418 | 2 |
| `drasi_lib::management::journal` | 468 | 1 |
| `drasi_lib::management::memory` | 191 | 3 |
| `drasi_lib::management::pruning` | 922 | 16 |
| `drasi_lib::management::record` | 340 | 10 |
| `drasi_lib::management::references` | 782 | 3 |
| `drasi_lib::management::runtime` | 328 | 9 |
| `drasi_lib::management::runtime::apply` | 316 | 1 |
| `drasi_lib::management::runtime::definitions` | 466 | 0 |
| `drasi_lib::management::runtime::driver` | 1169 | 2 |
| `drasi_lib::management::runtime::handle` | 630 | 0 |
| `drasi_lib::management::runtime::hosted` | 299 | 0 |
| `drasi_lib::management::runtime::isolated` | 162 | 0 |
| `drasi_lib::management::runtime::prepare` | 1014 | 0 |
| `drasi_lib::management::runtime::update_planning` | 1541 | 1 |
| `drasi_lib::management::seed` | 117 | 3 |
| `drasi_lib::management::store` | 200 | 12 |
| `drasi_lib::management::temporary` | 167 | 2 |
| `drasi_lib::management::transitions` | 629 | 3 |
| `drasi_lib::management::updates` | 91 | 5 |
| `drasi_lib::metrics` | 5 | 0 |
| `drasi_lib::metrics::query_metrics` | 117 | 4 |
| `drasi_lib::observability` | 36 | 0 |
| `drasi_lib::observability::bootstrap` | 113 | 4 |
| `drasi_lib::observability::component_log` | 258 | 7 |
| `drasi_lib::observability::detail_metrics` | 164 | 4 |
| `drasi_lib::observability::event_history` | 126 | 2 |
| `drasi_lib::observability::handled_branch` | 223 | 1 |
| `drasi_lib::observability::log_runtime` | 480 | 8 |
| `drasi_lib::observability::operations` | 1177 | 8 |
| `drasi_lib::observability::plugin_spans` | 342 | 10 |
| `drasi_lib::observability::plugin_telemetry` | 289 | 1 |
| `drasi_lib::observability::query_transaction` | 408 | 9 |
| `drasi_lib::observability::queues` | 164 | 3 |
| `drasi_lib::observability::telemetry` | 440 | 4 |
| `drasi_lib::observability::tracing_layer` | 243 | 6 |
| `drasi_lib::observability::worker` | 219 | 5 |
| `drasi_lib::queries` | 4 | 0 |
| `drasi_lib::queries::label_extractor` | 99 | 3 |
| `drasi_lib::queries::traits` | 24 | 1 |
| `drasi_lib::query_results` | 2 | 0 |
| `drasi_lib::schema` | 4 | 0 |
| `drasi_lib::state_stores` | 5 | 0 |
| `drasi_lib::state_stores::config` | 16 | 2 |
| `drasi_lib::state_stores::registered` | 86 | 2 |
| `drasi_lib::test_support` | 314 | 8 |
| `drasi_lib::test_support::lifecycle_contexts` | 67 | 0 |
| `drasi_lib::test_support::reconciliation` | 162 | 6 |
| `drasi_lib::test_support::reconciliation::checks` | 874 | 5 |
| `drasi_lib::test_support::reconciliation::harness` | 349 | 2 |
| `drasi_lib::test_support::results` | 476 | 6 |
| `drasi_lib::workers` | 9 | 0 |
| `drasi_query_common` | 45 | 0 |
| `drasi_query_common::configuration` | 251 | 3 |
| `drasi_query_common::definition` | 105 | 1 |
| `drasi_query_common::execution` | 190 | 2 |
| `drasi_query_common::publication` | 59 | 2 |
| `drasi_query_common::query_output` | 192 | 2 |
| `drasi_query_common::query_state` | 463 | 5 |
| `drasi_query_common::recovery` | 165 | 0 |

## Extraction limitations requiring review

**25 explicit diagnostics.** These are also searchable in the companion and retained in the JSON. An unresolved or erased target is never silently matched by its short name. The field declaration remains available even when no concrete matrix edge can be inferred.

- `drasi_contracts::component::compatibility::WaitEdge field awaited: generic/associated target N is not a concrete runtime type`
- `drasi_contracts::component::compatibility::WaitEdge field waiter: generic/associated target N is not a concrete runtime type`
- `drasi_contracts::definition::setting::Setting field 0: generic/associated target T is not a concrete runtime type`
- `drasi_contracts::internal::change::ProcessingContextNode field contribution: generic/associated target T is not a concrete runtime type`
- `drasi_contracts::runtime::workers::Observed field future: generic/associated target F is not a concrete runtime type`
- `drasi_contracts::runtime::workers::WorkerCompletion field 0: generic/associated target T is not a concrete runtime type`
- `drasi_contracts::telemetry::execution_scope::ScopedExecution field future: generic/associated target F is not a concrete runtime type`
- `drasi_contracts::telemetry::otel::TelemetrySampler field 0: generic/associated target S is not a concrete runtime type`
- `drasi_contracts::telemetry::otel_completed::OpenTelemetrySpanProcessor field sampler: generic/associated target S is not a concrete runtime type`
- `drasi_contracts::telemetry::otel_completed::Shared field processor: generic/associated target P is not a concrete runtime type`
- `drasi_core::graph::indexes::BundleResource field resource: generic/associated target T is not a concrete runtime type`
- `drasi_core::graph::scoped_index::ScopedIndex field inner: generic/associated target T is not a concrete runtime type`
- `drasi_core::hashing::spooky::SpookyHasher field m_data: symbolic array extent SC_BUF_SIZE`
- `drasi_core::hashing::spooky::SpookyHasher field m_state: symbolic array extent SC_NUM_VARS`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target K is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field map: generic/associated target V is not a concrete runtime type`
- `drasi_core::index_cache::lru::SafeLru field order: generic/associated target K is not a concrete runtime type`
- `drasi_core_types::models::timestamp_range::TimestampBound field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::application::constructor::SnapshotInput field 0: generic/associated target C is not a concrete runtime type`
- `drasi_lib::graph::engine::specification::SharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::engine::specification::WeakSharedResourceIdentity field 0: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::pipe::bounded::Receiver field receiver: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::pipe::bounded::Sender field budget: generic/associated target T :: Budget is not a concrete runtime type`
- `drasi_lib::graph::pipe::bounded::Sender field sender: generic/associated target T is not a concrete runtime type`
- `drasi_lib::graph::pipe::ordered_heap::PriorityQueueEvent field event: generic/associated target T is not a concrete runtime type`
