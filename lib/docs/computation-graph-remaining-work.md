# ComputationGraph remaining work

This is the list of open work for ComputationGraph in **drasi-core** and
DrasiLib, and for the parts of **learning-drasi-server** and **test-infra**
that exercise them.
[Consumers outside drasi-core](#phase-2) records what is left for them now
that they use the plugin model.
[Known silent data loss](#known-data-loss) lists the cases in which a
subscriber misses changes without any error; they come first.
[Open user decisions](#open-user-decisions) lists the questions only the
owner can answer.
[Codebase health](#codebase-health) holds dependency, duplication, structure
and comment work that changes no feature.
Implementation and qualification entries describe open work, not completed
requirements. The separate [existing-code review](#code-review-findings) also
records retained compromises and questions that need a decision rather than
necessarily a code change.
Drasi Server work is tracked in the
[Drasi Server remaining work](../../../drasi-server/docs/remaining-work.md)
document (SW entries) and is linked from here only where a Core entry depends
on it.

<a id="open-by-priority"></a>

**Open work by priority** (checked against `dac11b50a`, 13 December 2026,
after the Continuous Model rename):

| Priority | Open work |
|---|---|
| **High: silent data loss** | Re-reading producers: [CW-121](#cw-121), [CW-122](#cw-122), [CW-123](#cw-123). |
| **High: decisions already made, to implement** | [CW-168](#cw-168) the developer guide made definitive (plugins of every type) and a technical reference; [CW-147](#cw-147) drop rule IDs from user-visible output (D2); [CW-148](#cw-148) remove the one-value persistence settings (D3); [CW-149](#cw-149) one camelCase configuration record (D4). |
| **High: correctness and failure reporting** | [CW-170](#cw-170) an unfinished delivery-tracked operation after a restart; [CW-150](#cw-150) a source refused at start shows only as its subscriber's 300 s activation timeout; [CW-18](#cw-18) saved data and retries; [CW-19](#cw-19) and [NET-10](#net-10) deep input; [CW-17](#cw-17) background work; [CW-22](#cw-22) errors; [CW-23](#cw-23) status and log updates; [CW-108](#cw-108) element JSON; [CW-76](#cw-76) oversized records; [CW-44](#cw-44) required data connections; [Source X-03](#source-x-03) and [SP-10](#sp-10) credentials; bridge lifecycle and erase ([BR-02](#br-02), [BR-03](#br-03), [BR-04](#br-04), [BS-02](#bs-02), [BS-03](#bs-03), [BS-04](#bs-04), [BS-05](#bs-05), [BS-06](#bs-06)); [PF-02](#pf-02). |
| **High: qualification before a release claim** | [DX-11](#dx-11) plugin harness; [CW-85](#cw-85) CI gates; [CW-10](#cw-10), [CW-36](#cw-36), [CW-20](#cw-20), [CW-05](#cw-05), [CW-07](#cw-07), [CW-08](#cw-08), [CW-39](#cw-39), [CW-03](#cw-03), [CW-109](#cw-109), [CW-111](#cw-111) recovery and lifecycle; [CW-41](#cw-41), [CW-77](#cw-77), [CW-78](#cw-78) plugin and suite coverage; database qualification ([MY-30](#my-30), [MS-30](#ms-30), [SMS-30](#sms-30), [SP-08](#sp-08)); [CW-40](#cw-40), [CW-79](#cw-79) performance; [CW-69](#cw-69) API, [CW-73](#cw-73) release documentation, [DX-1](#dx-1) starter; [BR-30](#br-30), [BS-30](#bs-30) bridge tests; [PF-30](#pf-30) profiler. |
| **Medium** | [CW-172](#cw-172) `main`'s changes not yet on this branch (High before this branch replaces `main`); [CW-171](#cw-171) a store whose `declare` refuses its configuration is accepted; Managed updates and lifecycle ([CW-92](#cw-92), [CW-93](#cw-93), [CW-106](#cw-106), [CW-107](#cw-107), [CW-115](#cw-115), [CW-119](#cw-119), [CW-120](#cw-120), [CW-140](#cw-140), [CW-142](#cw-142), [CW-144](#cw-144), [CW-169](#cw-169)); a builder check without building ([CW-167](#cw-167)); the owned-state ABI path ([CW-159](#cw-159)); end-to-end Rebootstrap and Reset tests ([CW-151](#cw-151)); review-4 cleanup: duplicated rules and helpers ([CW-153](#cw-153), [CW-154](#cw-154)), compatibility leftovers ([CW-155](#cw-155)), typed causes ([CW-156](#cw-156)), stale tags and names ([CW-157](#cw-157)), structure ([CW-158](#cw-158)), rustdoc errors ([CW-152](#cw-152)); intermittent tests ([CW-124](#cw-124)); most plugin entries; codebase health ([CW-126](#cw-126), [CW-128](#cw-128), [CW-34](#cw-34), [CW-129](#cw-129), [CW-134](#cw-134)); test cost ([CW-87](#cw-87), [CW-37](#cw-37)). |
| **Low** | [CW-116](#cw-116), [CW-114](#cw-114), [CW-136](#cw-136), [CW-138](#cw-138), [CW-139](#cw-139), [CW-141](#cw-141), [CW-145](#cw-145), [CW-146](#cw-146), [CW-165](#cw-165), [CW-133](#cw-133), [CW-131](#cw-131), [CW-132](#cw-132), optional capabilities ([CW-74](#cw-74); [CW-71](#cw-71) and [CW-75](#cw-75) are Medium when long-lived managed deployments or another isolation profile are claimed), build speed in [CW-87](#cw-87). |
| **Deferred by the owner** | [CW-94](#cw-94) live input rebinding, [CW-95](#cw-95) plugin upgrade in place, [CW-130](#cw-130) comment pruning, [CW-166](#cw-166) extensible capabilities and an operator policy hook, and the [plugin and component taxonomy](#cw-161) (on hold). |
| **User decisions** | [Open user decisions](#open-user-decisions): [CW-160](#cw-160) to [CW-164](#cw-164), plus the decisions recorded inside entries (the three `main`-only plugins in [CW-44](#cw-44), the cargo-bylaw checks in [CW-172](#cw-172), [Reaction D-7](#reaction-d-7), [MY-36](#my-36), [CP-01](#cp-01), [Reaction D-13](#reaction-d-13), [GR-06](#gr-06), [CW-95](#cw-95) and the release versions under [Publishing](#phase-2-publishing)). |

**How to read it:**

- An **issue** is a confirmed gap or defect in implemented behavior.
- An **investigation** needs a reproduction before a fix can be chosen.
- **Qualification** means the behavior exists but lacks test evidence.
- An **improvement** adds capability, efficiency or maintainability.
- **USER-DEFERRED** entries are parked by an owner decision and should not
  be started without revisiting that decision.

Priority describes the impact on the affected deployment or release claim; it
does not mean every High item blocks every merge. Areas name the owning
repositories, not people. Statements marked **Unverified** have not been
confirmed against the code or by running tests.

Implementation work comes first. Test quality, coverage, CI selection,
reliability and measured qualification are grouped under
[Testing and qualification](#testing-and-qualification); implementation entries
link to their testing obligations there rather than repeating them. The
[testing guide](../../docs/contributing/contributing-code/contributing-code-tests)
describes ordinary Cargo and CI execution.

Drasi Core has one plugin model (plugin ABI 0.1.0, an unreleased breaking
change); the legacy plugin model and the linked query runtime are removed, with
no compatibility shims and no migration of stored state.
Component families that have no plugin yet are listed in [CW-44](#cw-44) and
[reactions without a plugin](#plugin-legacy-reactions). Resolved entries are
listed under [Closed entries](#closed-entries).

| Work area | Entries |
|---|---|
| Known silent data loss (High) | [Re-read after a restart](#cw-121), [relay stopped before its first change](#cw-122), [subscriber replacement window](#cw-123) |
| Decided, to implement (High) | [Drop rule IDs](#cw-147), [one-value persistence settings](#cw-148), [camelCase configuration record](#cw-149) |
| Open user decisions | [`DrasiError` variants](#cw-160), [plugin and component taxonomy](#cw-161) (on hold), [two inputs from one producer](#cw-162), [configuration-change history](#cw-163), [edits while a rebuild waits](#cw-164) |
| Managed updates and lifecycle | [Rebootstrap coordination](#cw-92), [named endpoints](#cw-93), [graph changes and live rebinding](#cw-94) (deferred), [plugin upgrade and configuration migration](#cw-95) (deferred), [temporary state-transfer files](#cw-136), [record namespace from a setting](#cw-138), [typed configuration change records](#cw-139), [differences for changes-only subscribers of a rebuild](#cw-140), [incompatible edges in the start report](#cw-141), [recreation in a running isolated child](#cw-142), [source progress after a reset erases external state](#cw-144), [a reset before construction completes](#cw-145), [start and stop for bootstrap providers and services](#cw-146), [subscriber follow-ups](#cw-119), [subscriber qualification](#cw-120), [cleanup deadline for large graphs](#cw-107), [start hold for built components that wait for a connection](#cw-169), [declared component descriptions](#cw-106), [durable query-edge resume](#cw-109), [retrying reactions at start and shutdown](#cw-115), [constructed bootstrap providers in batches](#cw-116), [input label selection validation](#cw-114), [source refusals at start](#cw-150), [checking a builder without building](#cw-167), [owned-state inventory off the completion transport](#cw-159) |
| Connectors and runtime boundaries | [Data connections](#cw-44), [provider plugins](#cw-118), [oversized query records](#cw-76), [element JSON in results](#cw-108), [bootstrap through continuous models](#cw-110) |
| Plugins: shared work | [Pause and stop](#cw-96), [standard plugin test harness](#dx-11), [configuration and secrets](#source-x-03), [update planning](#source-x-04), [retry policy](#source-x-05), [delivery contract](#reaction-x-03), [observability](#source-x-07), [starter project](#dx-1), [packaging](#dx-10), [provider and continuous model review](#cw-103) |
| Sources | [Network runtime](#plugin-source-network), [PostgreSQL](#plugin-source-postgres), [MySQL](#plugin-source-mysql), [SQL Server](#plugin-source-mssql), [SQLite](#plugin-source-sqlite), [HTTP](#plugin-source-http), [gRPC](#plugin-source-grpc), [bridge](#plugin-source-bridge), [counter and mock](#plugin-source-counter-mock) |
| Reactions | [Network runtime](#plugin-reaction-network-runtime), [HTTP](#plugin-reaction-http), [gRPC](#plugin-reaction-grpc), [SSE](#plugin-reaction-sse), [log](#plugin-reaction-log), [capture](#plugin-reaction-capture), [profiler](#plugin-reaction-profiler), [stored procedures](#plugin-reaction-storedproc-shared), [PostgreSQL](#plugin-reaction-storedproc-postgres), [MySQL](#plugin-reaction-storedproc-mysql), [SQL Server](#plugin-reaction-storedproc-mssql), [bridge](#plugin-reaction-bridge), [reactions without a plugin](#plugin-legacy-reactions) |
| Data, errors and diagnostics | [Saved-data formats](#cw-18), [deep data](#cw-19), [error messages](#cw-22), [status and log updates](#cw-23), [background work](#cw-17), [logging control](#cw-24), [request tracing](#cw-25), [measurements](#cw-26) |
| Scaling and maintainability | [Removed-component bookkeeping](#cw-33), [memory limits](#cw-29), [disk work](#cw-28), [processing repetition](#cw-32), [controller split and management code](#cw-34) |
| Codebase health | [Cleanup pass](#cleanup-pass), [dependencies](#cw-126), [copied code](#cw-128), [controller split](#cw-34), [doc comments](#cw-129), [comment pruning](#cw-130) (deferred), [licence headers](#cw-131), [`SAFETY` comments](#cw-132), [repository fixes](#cw-133), [rustdoc errors](#cw-152), [one place for each compatibility rule](#cw-153), [review-4 duplicates](#cw-154), [compatibility leftovers](#cw-155), [typed causes](#cw-156), [tags and names](#cw-157), [file size and layering](#cw-158) |
| Public API, dependencies and release | [Changes from `main`](#cw-172), [API curation](#cw-69), [mitigated dependencies](#cw-66), [capabilities and delegation](#cw-72), [release documentation](#cw-73) |
| Optional capabilities | [Store housekeeping](#cw-71), [pipe policies](#cw-74), [isolated hosts](#cw-75), [mixed scheduling proof](#cw-82), [secret changes in fingerprints](#cw-165), [extensible capabilities and policy hook](#cw-166) (deferred) |
| Test quality and CI | [Remaining intermittent tests](#cw-124), [credential-provider tests](#cw-83), [CI gates](#cw-85), [asynchronous tests](#cw-37), [build and fixture cost](#cw-87) |
| Behavior coverage | [Backend conformance](#cw-89), [loaded query plugin](#cw-77), [status and results](#cw-10), [query matching](#cw-13), [grouped results](#cw-12) |
| Recovery and failure | [Input recovery](#cw-14), [chained bootstrap](#cw-111), [completion proof](#cw-36), [interrupted reset](#cw-20), [safe stop](#cw-05), [overlapping changes](#cw-07), [cleanup](#cw-08), [combined failures](#cw-39), [extension failures](#cw-03), [retry questions](#cw-21), [ownership and limits](#cw-35), [Rebootstrap and Reset end to end](#cw-151) |
| Plugin boundaries, platforms and performance | [Real plugin libraries](#cw-41), [Protocol Buffers compiler](#cw-67), [isolated host profiles](#cw-91), [complete suites](#cw-78), [large applications](#cw-40), [query plugin overhead](#cw-79) |
| Existing-code review | [Core and value types](#code-review-core), [Lib contracts and telemetry](#code-review-lib), [plugins and shared crates](#code-review-plugins), [tradeoffs and workarounds](#code-review-tradeoffs), [tests and comments](#code-review-tests), [unimplemented paths](#code-review-paths) |
| Outside drasi-core | [Consumers outside drasi-core](#phase-2): what is left for Drasi Server, tutorials, test-infra and clients, and publishing |

Plugin work is grouped by plugin under [Sources](#sources)
and [Reactions](#reactions), after the shared plugin work. Plugin entries
use per-plugin IDs (for example PG-13 for the PostgreSQL source or SPG-01 for the
PostgreSQL stored-procedure reaction) because plugin design documents and code cite
them. Shared and decision IDs are qualified as Source or Reaction (for example
Source X-03, Reaction D-3) because the two families number them separately.

Keep IDs and anchors stable. Add new work here, as a new CW entry or a new
plugin ID in the plugin's section, rather than in a separate backlog or
checklist. Review-derived items keep their report IDs with a `CR-` prefix in
the [existing-code review](#code-review-findings). Related-work links connect
them to existing entries without replacing those entries or their IDs.

<a id="phase-2"></a>

## Consumers outside drasi-core

Drasi Server, its clients, learning-drasi-server and test-infra moved to the
plugin model, the query plugin and graph definitions (Server `e259dcc`,
learning-drasi-server `ecc0f30`, test-infra `27338bc`, all after the
Continuous Model rename), and build against this branch. There are no users
to migrate, so the renames are not repeated here: each repository follows
the current names. What is left for them is tracked in the
[Drasi Server remaining work](../../../drasi-server/docs/remaining-work.md),
which also holds the test-infra items (it is the Server that test-infra
runs). Core entries that a consumer waits on are [CW-146](#cw-146) (start
and stop of bootstrap providers and services, which the Server answers with
501) and [CW-150](#cw-150).

<a id="phase-2-dependencies"></a>
<a id="phase-2-configuration-keys"></a>
<a id="phase-2-cleanup-renames"></a>
<a id="phase-2-review-3-renames"></a>

**Closed (13 December 2026):** the earlier lists of dependency moves,
renamed configuration keys and the renames of the cleanup pass and review 3
described what the consumers had to change to build against this branch.
They have changed it. One dependency item remains on the Server side: it
still uses axum 0.7 and reqwest 0.12 (`drasi-server/Cargo.toml`), where Core
uses axum 0.8 and reqwest 0.13 ([CW-126](#cw-126)), so the combined build
graph has two versions of each.

<a id="phase-2-publishing"></a>

**Publishing.** release-plz publishes a package only when its version is above
the one on crates.io. Several packages here are not:

- `drasi-plugin-sdk` (a reused name: 0.12.0 on crates.io is the legacy SDK)
  and `drasi-host-sdk` are 0.11.3 here but 0.12.0 on crates.io;
- packages released from `main` after this branch diverged, such as
  `drasi-core`, `drasi-lib`, the query and function crates, `drasi-middleware`,
  `drasi-{mssql,mysql,postgres}-common` and the index crates, are one patch
  release behind.

The new `drasi-index-common` crate (shared index storage models, from the
cleanup pass) must be published before `drasi-index-garnet` and
`drasi-index-rocksdb`.

The plugins that took over legacy names (`drasi-source-*`, `drasi-reaction-*`,
`drasi-bootstrap-*`, `drasi-secret-store-file`) are already above their
published legacy versions. The packages listed above each need a version above
the published one before release-plz can publish them. Choosing those versions
(and whether to keep the reused `drasi-plugin-sdk` name) needs an owner
decision as part of the release; versions are set through release-plz, not by
hand, and changelogs stay generated by release-plz. **User decision**, needed
before the first release (Low until then). **Unverified:** the crates.io
versions above were not re-checked on 13 December 2026; check them with
`cargo search <crate>` before deciding.

<a id="known-data-loss"></a>

## Known silent data loss

In each entry below a subscriber misses changes and **no error is reported**,
so these come before other work. [CW-121](#cw-121) to [CW-123](#cw-123) affect
only producers that catch a returning subscriber up by **re-reading their own
stream**:

- SQLite journal sources without `coordinatedSnapshot`;
- the in-process test fixture `drasi-core/lib/src/test_fixtures/replayable_source.rs`;
- any future plugin source that declares re-read.

Producers that catch a subscriber up from their own history are not affected:
PostgreSQL (a temporary copy of the replication slot), MySQL (a second binlog
reader), SQL Server (change tables) and coordinated SQLite.

<a id="reread-mechanism"></a>

**How a re-read works.** When a subscriber's pipe is switched off (because the
subscriber stopped, failed or is being replaced), the pipe records the
position of the first change it skipped (`record_skip` in
`drasi-core/lib/src/graph/engine/edge_delivery.rs`). When the pipe is
switched on again, it waits for the producer to re-read from that position
(`await_reread_on_resume`), and the port view pins the producer there until
the subscriber has saved progress (`pins` and `pinned_targets` in
`graph/engine/port_progress.rs`). If no position is available, the wait is dropped
(`abandon_reread`, called from `edge_delivery.rs:887` and
`port_progress.rs:338`) and the pipe continues with the next live change.

The randomised subscription test
(`drasi-core/lib/src/graph/engine/port_progress/tests/catch_up/subscription_property.rs`)
steers around all three cases, so a passing run says nothing about them.

<a id="cw-121"></a>
<a id="ki-1"></a>

### Catch up a subscriber stopped before a restart through a re-read (CW-121, KI-1)

**Kind:** Issue. **Area:** Core graph (edge delivery and port progress).
**Priority:** High: silent data loss. **Effort:** Medium.

A durable subscriber of a re-reading producer that is stopped before the
process restarts, cleanly or by a crash, never receives the changes made while
it was away. The skip record that would trigger its re-read existed only in
memory in the previous process.

**Scenario:**

1. Source S re-reads its stream. Durable queries Q1 and Q2 subscribe to it,
   and Q2 has saved progress up to change 3.
2. Q2 is stopped. Q1 keeps running and saves progress. A stopped subscriber
   does not hold history, so the port view moves on and S releases history up
   to Q1's position.
3. Changes 4–8 are made. The process restarts, cleanly or by a crash.
4. Q2 starts and sends a catch-up request from change 3. The answer is
   "retained", meaning a re-read is possible.
5. No skip record exists, so nothing pins the view or makes Q2's pipe wait.
   Q2 continues from change 9, and changes 4–8 are never delivered.

The same happens if Q2 was in the middle of a catch-up when the process
restarted.

**Reproduction:**
`catch_up::a_subscriber_stopped_before_a_crash_catches_up_through_a_reread_after_it`
in `drasi-core/lib/src/graph/engine/port_progress/tests/catch_up.rs:1112`. It is
`#[ignore]`d, runs on the current-thread runtime and applies changes
`[1, 2, 3, 9]`, so it shows 4–8 missing. The randomised test does not reach
this case: its crash-during-catch-up step only picks subscribers of the
history-serving producer `B`.

**Fix options:**

- (a) **Recommended.** When a durable subscriber's catch-up request is
  answered by a re-read, pin the port view at the subscriber's saved position
  and make its edges wait for the re-read from switch-on. This is driven by
  the saved position rather than by an in-memory skip record, and gives exact
  catch-up.
- (b) Answer the catch-up with `PositionUnavailable`, so the subscriber resets
  with a new snapshot (AutoReset) or fails loudly (Strict). It is never
  silent, but it is not exact.
- (c) Persist the edges' skip records in the port view's store, so they
  survive a restart.

**Evidence:** `drasi-core/lib/src/graph/engine/edge_delivery.rs`
(`record_skip`, `await_reread_on_resume`, `abandon_reread`);
`drasi-core/lib/src/graph/engine/port_progress.rs` (`pins`,
`pinned_targets`, `check_catch_up`).

**Done when:** the ignored test passes and is enabled, with multi-thread
variants, and the randomised test's crash-during-catch-up step can pick
subscribers of the re-reading producer too.

<a id="cw-122"></a>
<a id="ki-2"></a>

### Re-read from the start for a relay stopped before its first change (CW-122, KI-2)

**Kind:** Issue. **Area:** Core graph and the producer protocol.
**Priority:** High: silent data loss, in a rare case. **Effort:** Medium.

A pass-through continuous model restarted before any change ever reached it loses
the changes it skipped while it was stopped.

**Scenario:**

1. Source S re-reads its stream and feeds a stateless relay T, which feeds
   query Q.
2. On T's very first activation, before any change has passed through T (so
   no saved position exists anywhere on the S → T → Q path), T is stopped.
3. Changes are made while T is stopped. T's input pipe records them as
   skipped, but there is no saved position to re-read after.
4. When T restarts, the re-read pin is abandoned (`abandon_reread`). Q never
   receives the skipped changes, and no error is reported.

**Scope:** rare, because it only happens on the very first activation, before
any change has flowed. The randomised test avoids it by making one change on
each producer before any disturbance (`scenario` in
`subscription_property.rs`).

**What remains:**

- Add a "re-read from the start" request to the producer protocol, because
  there is no position before the first change.
- At minimum, when a re-read is abandoned while changes were skipped, fail
  the downstream subscribers loudly (`SourceResetRequired`) instead of
  dropping the wait silently.

**Evidence:** `drasi-core/lib/src/graph/engine/edge_delivery.rs:887`
and `port_progress.rs:338` (`abandon_reread`).

**Done when:** a test that stops a relay before its first change, makes
changes and restarts it shows Q receiving every change (or, for the minimum
fix, failing with `SourceResetRequired`), and the randomised test no longer
needs its opening change.

<a id="cw-123"></a>
<a id="ki-3"></a>

### Close the replacement window for subscribers of a re-reading producer (CW-123, KI-3)

**Kind:** Investigation, then issue. **Area:** Core graph (edge delivery).
**Priority:** High: silent data loss. **Effort:** Small to medium.

Replacing a subscriber of a re-reading producer while changes are flowing can
lose a change.

**Scenario:**

1. Durable query Q subscribes to a re-reading source S.
2. Q is replaced while S is emitting changes, for example by an update to
   Q's definition.
3. Between the old instance's edge being removed and the new instance's edge
   being installed, a change can be sent that reaches neither edge. The new
   instance never receives it.

**Observed:** seeds 54 and 402 on the multi-thread runtime, about 1 seed in
300, at 600 seeds × 25 steps. This was seen before the re-read fixes in
commit `997b3f7a`; one of them makes the new edge inherit the old edge's skip
record, which closes part of the window. The case has **not been re-checked**
since. To keep the default run stable, the randomised test's replaceable
subscriber (`REPLACEABLE`, `subscription_property.rs:46`) subscribes to
the history-serving producer `B`, not the re-reading producer `A`.

**What remains:**

1. Move `REPLACEABLE` to producer `A`.
2. On the multi-thread runtime
   (`random_subscription_changes_leave_every_other_subscriber_exact_multi_thread`),
   run `DRASI_SUBSCRIPTION_SEED=54 DRASI_SUBSCRIPTION_SEEDS=1
   DRASI_SUBSCRIPTION_STEPS=25`, the same with seed 402, and then 600 seeds ×
   25 steps (`DRASI_SUBSCRIPTION_SEEDS=600 DRASI_SUBSCRIPTION_STEPS=25`).
3. If a change is still lost, install the new edge, switched off and carrying
   the old edge's skip record, before removing the old one, so that no change
   can fall between them.

**Evidence:** `drasi-core/lib/src/graph/engine/port_progress/tests/catch_up/subscription_property.rs`
(`REPLACEABLE`, `scenario`); `drasi-core/lib/src/graph/engine/edge_delivery.rs`.

**Done when:** `REPLACEABLE` subscribes to `A` in the default run and the
600 × 25 multi-thread run passes.

<a id="open-user-decisions"></a>

## Open user decisions

Each entry below needs an answer from the owner before the work can start.
The options say what each changes for a user. Decisions already made and
still to implement are entries of their own ([CW-147](#cw-147) to
[CW-149](#cw-149)). The child-instance questions of 8 December (routing a
directive into a child instance, and passing it parameters and a temporary
directory) are settled: isolation groups replaced nested child definitions
(spec 4.6), the parent compiles the whole graph and passes a child the
directives for its components (`components/instance-host/src/protocol.rs`,
`directives`), and each child gets a temporary directory beneath the host's
(`components/instance-host/src/config.rs`, `temporary_directory`).

<a id="cw-160"></a>

### Keep or drop the "no new `DrasiError` variant" rule (CW-160)

**Kind:** Decision (user). **Area:** Core (`lib`) public errors.
**Priority:** Medium. **Effort:** Small once decided.

`lib/AGENTS.md` says "do NOT add a `DrasiError` variant (the enum is not
non_exhaustive, so that breaks the public API); carry a typed error inside
`anyhow` and `downcast_ref` at the boundary". The fact is true
(`lib/src/error.rs:177`, `pub enum DrasiError` has no `#[non_exhaustive]`),
but the reason is backward compatibility, which does not apply while there
are no users.

**Options:**

- **A. Keep the typed-cause convention** (typed errors inside `Internal`,
  reached with `DrasiError::downcast_ref`), and reword the reason as a design
  choice: a small stable set of categories, with detail in typed causes.
  Nothing changes for a user.
- **B. Allow new variants for errors callers must match** (for example a
  definition refusal or a partial start), and mark the enum
  `#[non_exhaustive]` before the first release. Callers match variants
  instead of downcasting; existing `downcast_ref` call sites in Drasi Server
  change.

**Evidence:** `lib/AGENTS.md` (error rules); `lib/src/error.rs`
(`ComponentNotFoundError`, `PartialStartError`, `DrasiError::downcast_ref`).

**Done when:** the decision is recorded in `lib/AGENTS.md` with its reason,
and, for B, the enum is `#[non_exhaustive]`.

<a id="cw-161"></a>

### Settle the plugin and component taxonomy (CW-161)

**Kind:** Decision (user). **Area:** Contracts, plugin SDK, Host SDK,
Server. **Priority:** Medium. **Effort:** Depends on the answer.
**Status:** USER-DEFERRED (on hold since 8 December 2026: "don't start any
changes to the plugin/component taxonomy and naming until we have this
cleared up").

The owner's model: a plugin is a package that defines one or more
components; a component is anything configured into a graph or a DrasiLib
instance, with a type (source, continuous model, reaction, bootstrap
provider, identity provider, …) and a kind (`drasi.postgres/changes`). The
Continuous Model rename settled the type names (`ComponentRole` is
camelCase, `continuousModel`). These questions are open:

- **A. Kind format** when one plugin has several kinds of one type, and for
  third-party publishers (`<publisher>.<type>/<name>`?). Today kinds are
  `drasi.<family>/<name>` (`drasi.postgres/coordinated-changes-bootstrap`,
  `drasi.network/grpc-delivery`).
- **B. State store versus index provider.** This branch has one `storage`
  entry, served by an index provider, that holds query indexes and all
  processing state; `main` keeps them separate. Split them (a new component
  type and its design) or keep one and name it.
- **C. `role` in the Server's `/status` and `/runtime`**, and how stores and
  bootstrap providers are classified there.

**What each changes for a user:** A changes every kind string in
definitions and plugin packages; B changes the `storage` section of a
definition and which plugins a user installs; C changes the Server's API
responses.

**Done when:** each question is answered and the follow-up work is entered
here as new entries.

<a id="cw-162"></a>

### Let a Continuous Query read two outputs of one producer, or record the limit (CW-162)

**Kind:** Decision (user). **Area:** Query plugin (`query-common`).
**Priority:** Medium. **Effort:** Medium (option A).

Spec 3.4 allows any continuous model to read two outputs of one producer
(for example `ordered` and `ordered.late`). The query plugin refuses it with
"duplicate query input" (`components/query-common/src/configuration.rs:172`),
because it keys its inputs by producer. The refusal reaches the user as a
plugin rule (R7) at configuration time.

**Options:**

- **A. Key query inputs by producer and port.** A query can join a stream
  with its late-arrivals port, like any other continuous model. Changes the
  query plugin's input keys and its stored input progress.
- **B. Keep the refusal** and state the limit in the specification and the
  query plugin's `CONFIGURATION.md`. Users relay the second port through
  another component.

**Done when:** A is implemented with a test that reads two ports of one
producer, or B is documented.

<a id="cw-163"></a>

### Decide how much history a configuration-change query keeps (CW-163)

**Kind:** Decision (user). **Area:** Core (`lib`, `drasi.lib/configuration-changes`).
**Priority:** Low. **Effort:** Small.

The `drasi.lib/configuration-changes` source publishes each configuration
change as a `ConfigurationChange` node plus the changed component, graph,
instance and resource nodes (`lib/src/management/change_source.rs`). Every
change node is added and kept, so a query over it sees the whole history
since it started; component nodes are updated and removed, so they show the
current configuration.

**Options:**

- **A. Keep every change node** (current; recommended when the question was raised on 8 December
  2026). Queries can audit history; a query's state grows by
  one small node per change.
- **B. Keep only the latest change node.** Bounded state; history only from
  `DrasiLib::configuration_changes`, not from queries.

**Done when:** the choice is recorded in `docs/reference/managed-configuration.md`
and, for B, the source deletes the previous change node, with a test.

<a id="cw-164"></a>

### Decide whether an edit replaces an update waiting for the next start (CW-164)

**Kind:** Decision (user). **Area:** Core (`lib`, managed updates).
**Priority:** Low. **Effort:** Small to medium.

An update that needs a rebuild, applied to a stopped instance, waits for
the next start. Until then a further edit of the same component is refused
("component `{}` ({id}) already has an incomplete accepted update",
`lib/src/management/runtime/update_planning.rs:1017`).

**Options:**

- **A. The newer edit replaces the waiting one** (recommended when the question was raised on 8 December 2026). Several edits to a stopped instance are possible; one
  rebuild runs at start, for the final configuration.
- **B. Keep refusing.** The user starts the instance and lets the rebuild
  finish before editing that component again.

**Done when:** the choice is recorded in `docs/reference/managed-configuration.md`
and, for A, a test makes two edits to a stopped instance and sees one
rebuild of the final configuration.

<a id="implementation-and-integration"></a>

## Implementation and integration

<a id="cw-92"></a>

### Coordinate safe rebootstrap during managed updates (CW-92)

**Related review finding:** [CR-A02](#cr-a02), the PostgreSQL TRUNCATE reset
gap; explicit source rejection is not downstream resynchronization.

**Kind:** Unsupported capability. **Area:** Core, plugin SDK and Host SDK, query plugin, Server.
**Priority:** Needed for general graph recovery; query replacement already
works without it. **Effort:** Large.

Some configuration changes make a component's retained state wrong, so the
component must discard it and rebuild from a snapshot (`Rebootstrap`) or restart
from the live stream (`Reset`). Today only a query can do this on its
own; there is no graph-wide protocol that makes a reset safe when other
components depend on the reset component's state or input.

**What works today:** The query plugin's factory plans a semantic
change with unchanged inputs as `Recreate` + `Rebootstrap` (if the query has
bootstrap inputs) or `Recreate` + `Reset` (streaming-only), and an
output-retention increase as `InPlace` + `Preserve`. It rejects changes to
inputs, output stream, storage, bootstrap or recovery policy. The managed planner
also rejects a data reset that changes the query's live inputs. Every other
factory rejects an update directive unless it declares `Recreate` update support,
and none except the query plans `Rebootstrap`/`Reset`.

**Example of the gap:** A query `orders-by-region` changes its `WHERE` clause but
keeps the same output columns. A second query and an SSE reaction consume its output.
The query can rebuild itself, but nothing ensures the downstream query
resynchronizes, that changes arriving during the snapshot are neither lost nor
applied twice, or that a crash midway resumes the same reset rather than running
it again.

**What remains:** A graph-owned reset protocol, built on the existing
configuration owner, lifecycle operations, bootstrap/read services and
recovery-domain ownership, that before discarding state:

1. Identifies the actual snapshot frontier and keeps a path for changes arriving
   after it. An available provider or an empty bootstrap result is not proof.
2. Decides which queued work the snapshot supersedes, retains or replays the
   rest, never silently drops unconfirmed output, and persists the operation
   identity and boundaries so retries and restarts neither reset twice nor
   resume an unconfirmed operation.
3. Coordinates affected downstream queries and stateful subscribers, confirms they
   resynchronized, and leaves shared history and other subscribers' obligations
   intact.

Do not treat a factory's plan, the presence of a factory, or
`reset_configuration: true` as these guarantees, and do not report a semantic
change as `Preserve`.

**Evidence:** `drasi-core/components/continuous-models/query/src/update.rs:39-118`
(query plan), `drasi-core/lib/src/management/runtime/update_planning.rs:9-14`
(data reset requires `Recreate`) and `:523-531` (query reset cannot change
live inputs), `drasi-core/components/plugin-sdk/src/export.rs:979-989`
(directive rejected without declared `Recreate` support),
`drasi-core/components/host-sdk/src/plugins/processing/reset.rs` (memory and
persistent reset handling).

**Done when:** Real query pipelines change output shape, and change
semantics with unchanged columns. Independent result oracles verify the
snapshot/live boundary, retained post-frontier changes, downstream query and
stateful-subscriber resynchronization, and that unaffected subscribers are
untouched. Cancellation, cleanup failure and process exit before and after reset,
bootstrap and completion either resume the same operation safely or leave it
visibly blocked without losing ownership or data. Unsupported
provider/subscriber combinations are rejected before any destructive work.

<a id="cw-93"></a>

### Persist and resolve named graph endpoints once (CW-93)

**Kind:** Unsupported authoring capability. **Area:** Core, Server, test-infra.
**Priority:** Medium. **Effort:** Medium.

Graph edges name their endpoints by component UUID, and a UUID exists
only after its component is declared. A graph subscriber therefore cannot be
declared in one request with an edge to a producer, identified by name, that
will be declared in a later request.

**Example:** Request 1 declares reaction `alerts-sse` with an input edge from
`orders-query`. Request 2 later declares `orders-query`. Today request 1 must
either omit the edge (declare the reaction disconnected and wire it after request 2
returns the query's UUID) or be submitted after request 2.

**What works today:** Graph additions can declare UUID-addressed
`relationships` to previously accepted components; `boundary_relationships`
stores edges to configured (`QueryConfig`) queries. Required links bind once
both endpoints exist. Query declarations' pending name references do not apply
to graph endpoints; an unresolved name is not a graph endpoint.

**What remains:** A named-endpoint declaration for graph components, managed by the
configuration owner, that waits for a later declaration with that name and binds
exactly once to its assigned UUID. The unresolved intent and the eventual
binding survive acceptance, request retry and restart. Renaming the producer or
reusing its old name never retargets a resolved edge. Role, port and schema are
validated before the connection is published. Do not derive UUIDs from names,
create placeholder components, use external IDs as a workaround, or add a second
mutable graph registry. Until then, helpers that need named producers
must require the producer first or offer explicit two-step wiring.

**Evidence:** `drasi-core/lib/src/graph/engine/topology.rs:91-119`
(`DesiredRelationship` keyed by `EdgeDefinition`; `boundary_relationships`),
[maintainers guide](computation-graph-maintainers-guide.md#a-graph-definition-is-compiled-into-the-desired-state).

**Done when:** Public-API tests cover subscriber-before-producer in separate
requests, missing and wrong ports, duplicate names, rename and name reuse,
request retry and restart, and prove that a resolved binding never follows a
different component.

<a id="cw-94"></a>

### Review managed graph changes and live input rebinding (CW-94)

**Kind:** Design review / disabled functional coverage.
**Area:** Core, plugin SDK/Host, SSE reaction.
**Status:** USER-DEFERRED until the other build and test failures are resolved.
No implementation plan is adopted.

A managed update cannot change which upstream components feed a running
component that binds its own inputs. Re-pointing a live SSE reaction to a different
query requires removing and re-adding it, and the tests that would cover live
rebinding are disabled.

**Example:** SSE reaction `alerts-sse` reads from `orders-query`. A managed update
that changes its input to `orders-query-v2` is rejected at acceptance with
"live input-binding changes require current/proposed graph bindings; the
specification-only update planner cannot establish them", even though the SSE
factory itself would assess the change as `Replace` + `Preserve`.

**Current state:** DrasiLib's configuration owner handles all managed changes;
raw graph reconciliation cannot bypass it. The planner rejects any input change
for a created component whose factory binds inputs. The SSE factory supports
update planning and assesses an input change as `Replace` + `Preserve`, but that
assessment is never reached through a managed update. Construction-time input
binding and a preview's replacement decision do not count as permission to
update a managed component.

**Disabled tests:** In `drasi-core/components/host-sdk/tests/network_loopback/sse_tests.rs:896-911`
(test target `network_loopback`), both tests carry
`#[ignore = "CW-94: deferred pending graph-change design review"]`:

- `sse_declared_inputs_follow_a_live_rebind_on_current_thread`
- `sse_declared_inputs_follow_a_live_rebind_on_multi_thread`

Their bodies and assertions are kept intact as a reference, covering both
statically linked and dynamically loaded plugins. They provide no passing
coverage of live rebinding.

**What remains:** Once the other build and test failures are resolved, agree the
desired managed graph-change design with the user, covering managed acceptance,
actual binding and factory assessment, affected generations, recovery and
cleanup together. Do not make the tests pass with a temporary graph, an owner
bypass, a forced replacement or an "unsupported" error oracle.

**Evidence:** `drasi-core/lib/src/management/runtime/update_planning.rs:563-572`
(rejection), `drasi-core/components/reactions/sse/src/config.rs:428-444`
(SSE assessment), `drasi-core/components/plugin-sdk/src/update_planning.rs:61-66`
(`inputs_changed`).

**Done when:** The design is agreed, and re-enabled tests cover affected and
unaffected components and live streams, on both Tokio flavors and both plugin
loading paths. Until then, report this coverage as deferred.

<a id="cw-95"></a>

### Upgrade plugins in place and migrate their configuration (CW-95)

**Kind:** Unsupported capability / design decision.
**Area:** Core, plugin SDK/Host, Server. **Priority:** Medium. **Effort:** Large.
**Status:** USER-DEFERRED. Exact version matching stays until this is picked up.

A component is bound to the exact plugin build that created it, so a new plugin
release cannot take over existing components. Moving to the new build means
removing and re-adding each component, which discards its state and disrupts
downstream components.

**Example:** A graph contains an SSE reaction created by plugin
`drasi-reaction-sse@0.4.0`. After installing `@0.4.1`, the stored
component still names `0.4.0`; restoring it fails unless `0.4.0` is also loaded.
If `0.4.1` also raises the configuration version from 1 to 2, stored v1
configuration is rejected because there is no migration.

**Current state:** `ImplementationIdentity` (name, version, plugin ID and package
version) is matched exactly everywhere: factory lookup, plugin registration
(`id@version`), provenance checks and managed updates. A factory declares one
`configuration_version`, and stored recipes and Server configuration files must
match it exactly. Plugin libraries are never unloaded, so two builds of one
plugin can be loaded side by side. ABI safety does not depend on the package
version; `abi_version` and `wire_version` are checked separately.

**Decision required first:**

| Option | On a new package release | Trade-off |
|---|---|---|
| A: exact matching (current) | Both builds can be loaded; components move by removal and addition. | Side-by-side and canary moves, but every release loses state. |
| B: ignore package version in matching | One build per plugin ID; replace and restart, components upgrade in place. | Keeps state; no side-by-side builds. |
| C: A plus explicit per-component "rebind to version" | Both builds loaded; upgrade on request. | Both benefits; most complex; needs a rule to retire old builds. |

**What remains once B or C is chosen:**

1. Allow one package version per plugin ID (Option B), and make provenance and
   accepted-update identity checks ignore the package version on the upgrade
   path only. Resource recipes (bootstrap, bootstrap coordination,
   time merge) and the transactional continuous model registry also key on the full
   identity and must be upgraded too.
2. Replace `configuration_version` with a supported range
   (`minimum..=current`) and add a pure `migrate_configuration(from, config)`
   to the factory planner: no I/O, clock, randomness or secret resolution; it
   never changes descriptor, ports, role or bindings. Out-of-range or newer
   versions fail without touching stored state.
3. Provide an SDK migration-chain helper (one step per version, contiguity
   checked at registration) with golden-fixture and idempotence test support.
4. On load, migrate a stored component's configuration, have the plugin assess
   the change and choose `Preserve`, `Rebootstrap` or `Reset`, check feasibility
   with existing update planning (see [CW-92](#cw-92)), and run it as an ordinary
   accepted update with a deterministic operation ID. Initialization receives
   the previous package and configuration versions so the plugin can migrate its
   own persisted state. Failure leaves a visible error state; there is no
   automatic fallback.
5. Make Server's file-based configuration use the same migration.

Open questions: a `Reset`/`Rebootstrap` upgrade causes a processing gap and may
start an expensive rebuild on restart without confirmation; migration is
forward-only, so rollback needs the old binary plus a pre-upgrade configuration
snapshot; unverified whether the previous versions are enough for plugins to
judge state compatibility or whether some need their own state version.

**Evidence:** `drasi-core/components/contracts/src/component/identity.rs:9-25`,
`drasi-core/components/host-sdk/src/plugins/library.rs:514,707`
(`mem::forget`), `drasi-core/components/host-sdk/src/plugin_registry.rs:144-147,696-703`,
`drasi-core/lib/src/graph/engine/topology.rs`,
`drasi-core/components/plugin-sdk/src/metadata.rs:289-292,556-560`,
`drasi-core/lib/src/graph/engine/resources.rs`,
`drasi-core/components/continuous-models/query/src/update.rs:44-58`,
`drasi-core/components/host-sdk/src/management/time_merge.rs`,
`drasi-core/components/host-sdk/src/plugins/bootstrap/coordination.rs`,
`drasi-core/lib/src/graph/continuous_models/transaction.rs`. **Unverified:** the cleanup pass
moved this code; the paths without line numbers were not re-derived, and two
earlier references (a component runtime and a Host bootstrap module) could not
be traced.

**Done when:** A reference factory at configuration v3 with a v1→v3 chain
restores stored v1 and v2 components through static and dynamic loading;
`Preserve`, `Rebootstrap` and `Reset` upgrades each run with the plugin choosing;
unsafe choices, unsupported assessments and failed migrations leave a visible
error; out-of-range versions leave stored state unchanged; secret references stay
unresolved; an interrupted upgrade retries with the same operation ID; a broken
chain fails registration; and the chosen option's loading rule is enforced with
a clear error.

<a id="cw-106"></a>

### Finish declared component descriptions (CW-106)

**Kind:** Improvement. **Area:** Core, Host SDK, plugin SDK. **Priority:** Medium.
**Effort:** Medium.

Components declare an `InstanceDeclaration`: claims (capabilities provided
and required at the component, its ports and its slots) and relational facts
(`ComponentDescription`). Factories declare it with their pure `declare` from
their configuration and the claims of bound resources, within their kind's
four lists; constructed components report it through `Component::claims` and
`Component::description`; and the graph matches claims when it binds edges
and resources, recording a mismatch on the nodes. The engine matches only
`persistence`, `outputIdentity`, `replay` and `exactlyOnceDelivery` so far
(stage 1a of the compatibility design; the full matcher is stage 2).

**What remains:**

- QoS replay pipes that need producer identity are not yet checked against
  the producer's description.
- An instance's declaration is its factory's `declare` answer; the
  plugin's constructed object does not report its own claims across the
  ABI, so the instance-versus-factory check is meaningful only for in-process
  components.
- Constructions outside the graph (for example the Host's query factory
  adapter) derive the claims of bound resources from the bound objects;
  resource handles created without `with_claims`/`with_persistence` claim
  nothing and satisfy no requirement.
- Bootstrap facts are declared: providers declare completion (quiescent or
  durable), pairing protocol, element namespace and identity; sources declare
  their coordination offer and element identity; the Host declares bootstrap
  port facts; the graph checks bootstrap edges (`check_bootstrap_edge`), and a
  relay's completion is resolved through its own providers.
- Most network sources declare their own progress persistence as
  `Undeclared`; declare it where a requirement needs it. The PostgreSQL,
  SQLite and MySQL sources declare theirs and require a durable progress
  binding (`source_progress`) for the modes whose cursors must survive a
  restart (their untracked modes declare `Volatile`); the SQL Server source
  declares the durability of its bound `source_progress` owner.
- Component progress persistence is declared but not yet compared along an
  edge: nothing refuses a `Volatile` source feeding a query with durable
  progress (see [MY-36](#my-36)).
- The in-process graph does not refuse a subscriber that keys delivery on
  producer identity without declaring a keyed input; only the Host SDK refuses
  such subscribers
  (`drasi-core/components/host-sdk/src/plugins/factory/requests.rs:402-405`). An
  incompatible producer is then found only when the subscriber's delivery
  runner rejects a delivery. **Unverified:** whether that rejection reaches
  the graph unclassified, which the graph retries as transient.
- Bootstrap edges do not compare output volatility with a persistent
  subscriber. A persistent query given a volatile upstream output snapshot is
  accepted at binding (a `Durable` acceptance takes any completion) and fails
  only when the bootstrap runs ("persistent query cannot bootstrap from a
  volatile output",
  `drasi-core/lib/src/graph/bootstrap/output.rs:167-170`). Declare snapshot durability on bootstrap outputs
  and refuse this in `check_bootstrap_edge`.
- The further facts identified by the compatibility audit (recovery and
  control messages, ordering, bootstrap capabilities, archive and atomic
  publication support, credential kinds) belong in this model rather than in
  new mechanisms.

**Evidence:** `drasi-core/components/contracts/src/component/description.rs`;
`drasi-core/lib/src/graph/engine/controller/compatibility.rs`
(`declared_description`, `check_edge_compatibility`,
`record_incompatible_edge`);
`drasi-core/components/host-sdk/src/plugins/factory/requests.rs`
(`describe_request`).

**Done when:** every compatibility fact the graph relies on is declared in
the description and checked when the edge or resource is bound.

<a id="cw-136"></a>

### Write temporary state-transfer files into the instance's temporary directory (CW-136)

**Kind:** Improvement. **Area:** Core (`lib`). **Priority:** Low.
**Effort:** Small.

A connection whose policy has `stateTransfer: {temporaryFile: ...}` seals its
starting state in an anonymous file in the system temporary directory, even
when the program gave the instance a temporary directory
(`DrasiLibBuilder::with_temporary_directory`), which temporary stores already
use.

**What remains:** when the instance has a temporary directory, write these
files into it (`tempfile_in` instead of `tempfile`). The graph engine does not
know the directory, so it must be passed from the instance's graph through
`engine/state_lane.rs` (`file_lane`), `output/state_transfer/lane.rs`
(`FileWriter::open`), `output/catalogue.rs` (`seal_stream`) and
`output/state_transfer/file.rs`. Without a directory, the system temporary
directory stays the default.

**Evidence:** `FileWriter::open` calls `tempfile::tempfile`
(`lib/src/graph/output/state_transfer/file.rs`).

**Done when:** a `temporaryFile` transfer of an instance built with a
temporary directory writes inside that directory, and one without keeps
using the system temporary directory, with a test for each.

<a id="cw-138"></a>

### Declare a record namespace taken from a setting (CW-138)

**Kind:** Improvement. **Area:** Core (`lib`), plugin SDK, Host SDK and
continuous models. **Priority:** Low. **Effort:** Small.

A factory declares, for each output port, the namespace its records carry:
its own component ID, the port's output dataset, or the namespace each record
arrives with (`Capabilities::record_namespaces`). A producer whose namespace
is one of its own settings cannot declare it, so a position marked
`x-drasi-ref: namespace` that names such a producer is refused. The
Continuous Optimizer (`drasi.standard/optimization`) is one: its output
namespace is its `namespace` setting, else its component ID
(`components/continuous-models/optimizer/src/component.rs`, `namespace`), and it
declares none (decided 6 December 2026).

**What remains:** a fourth declaration, "the namespace is my setting X"
(falling back to the component ID when X is unset), in
`drasi_contracts::definition::RecordNamespace`, the plugin metadata and the
Host SDK factory's `record_namespace`; the compiler fills the position from
the producer's stored value of X (refusing a reference there); the
Continuous Optimizer declares it.

**Done when:** a definition can name the Continuous Optimizer's output at
a namespace position, with and without its `namespace` setting, with a test.

<a id="cw-139"></a>

### Type the configuration change's pipes, policies and recovery (CW-139)

**Kind:** Improvement. **Area:** Contracts and core (`lib`).
**Priority:** Low. **Effort:** Medium.

A configuration change (`drasi_contracts::configuration_change`) is typed
throughout, except where its records carry a type the graph engine owns: a
connection's pipe and relationship policy, a component's recovery
requirements, a reference site's address and a resource's role and
ownership. Those are written in DrasiLib's stored form, as plain JSON (or
strings), so the generated `configuration-change.schema.json` describes them
only as values (decided 7 December 2026: no engine type moves for the diff).

**What remains:** move or mirror `DesiredPipe` with its pipe settings,
`RelationshipPolicy`, `RecoveryRequirement`, `ReferenceAddress`,
`ResourceRole` and `ResourceOwnership` into contracts as plain serializable
types with schemas, and use them in the change records.

**Evidence:** the `Value` and `String` fields of `ConnectionRecord`,
`ComponentRecord::recovery`, `ReferenceSite::address` and
`ResourceSpecificationRecord` (`components/contracts/src/configuration_change.rs`).

**Done when:** the committed schema types each of these fields, and a change
read back from JSON is refused when one of them is malformed, with a test.

<a id="cw-140"></a>

### Send the difference to changes-only subscribers of a rebuilt component (CW-140)

**Kind:** Improvement. **Area:** Core (`lib`) and reactions.
**Priority:** Medium. **Effort:** Large.

When a component is rebuilt from its inputs, the change plans its
subscribers too (spec 7.3, "Rebuilds cascade"). A subscriber that takes
changes only, such as a reaction that writes to an external system, follows
the rebuilt component from the rebuild (decided 9 December 2026, "for
now"). The external system can then keep elements the rebuilt component no
longer produces, because no deletes are sent for them. A user who needs it
exact must give that reaction a starting state.

**What remains:** look again at sending such subscribers the difference
between the old and the rebuilt contents, as deletes, inserts and updates,
so external systems stay exact without a starting state; decide what it
costs to keep or recompute the old contents during a rebuild.

**Evidence:** `cascade_rebuilds` in `lib/src/management/runtime/update_planning.rs`.

**Done when:** a changes-only reaction of a rebuilt component ends with
exactly the rebuilt contents in the external system it feeds, with a test,
or the decision not to is recorded.

<a id="cw-141"></a>

### Report an incompatible edge at start, whichever outcome it lands in (CW-141)

**Kind:** Bug. **Area:** Core (`lib`) and the developer guide.
**Priority:** Low. **Effort:** Small.

The developer guide's "Try it" in "Declare what a component guarantees" makes
Stockroom's `alerts` reaction require `exactlyOnceDelivery` of an in-memory
query. Run directly, the binary stops with the expected message
("component 'alerts' failed: the input requires `outputIdentity(durable)` of
the producer's output, which provides `outputIdentity(volatile)`"). In two
of two runs under `cargo run --locked` (10 December 2026) it printed only the
start report instead: "activation failed: {…: NotCreated, …: Started, …:
NotCreated}", with the query and the reaction `NotCreated` and no cause.
Stockroom's `cli::error_messages` expands only `StartOutcome::StartFailed`
outcomes, so when the incompatibility leaves the components `NotCreated`
the cause is never shown. Which outcome a run lands in appears to depend on
timing; not confirmed to predate stage 1a of the compatibility design.

**What remains:** find why the outcome differs between runs, and make the
start report carry the binding failure for a `NotCreated` component (or make
`error_messages` read it from the component's failure), so the message never
depends on timing.

**Evidence:** `lib/docs/developer-guide/stockroom/src/cli.rs`
(`error_messages`); `lib/src/graph/component/lifecycle.rs`
(`LifecycleReportError::Start`).

**Done when:** the "Try it" prints the incompatibility on every run, with a
test.

<a id="cw-142"></a>

### Keep the output flowing when a component is recreated in a running isolated child (CW-142)

**Kind:** Bug. **Area:** Core (`lib`) and the instance host.
**Priority:** Medium. **Effort:** Medium.

Recreating a component inside a running isolated child instance (4.6) stops
its output: the recreated component's first emission is refused with
"output sequence must strictly increase", so its subscribers in the child and
the parent receive nothing more from it. A change of an isolated component's
own configuration is planned from its fingerprints as a recreation in the
running child, so an ordinary configuration change hits it. It reproduces
with a `replace` directive of the component on the code before stage 3 of
the compatibility work, so it is not caused by fingerprint planning.

**What remains:** find why the recreated component's output numbering starts
at or below what the graph last accepted from the old one in the child (the
child's graph keeps the port's last sequence across the recreation while
the new object numbers from its own start, or the bridge source's position
is carried over), and make a recreation there continue the numbering as one
outside a child does. Restore the removed step of the instance-host test.

**Evidence:** the step that changed `arithmetic`'s own configuration in the
running child was removed from
`components/instance-host/tests/processes.rs`
(`data_crosses_isolation_boundaries_and_follows_changes_moves_and_crashes`,
comment "A change of arithmetic's own configuration is planned as one
outside the group would be ... which does not yet keep the data flowing");
the refusal is in `lib/src/graph/engine/emissions.rs` ("output sequence must
strictly increase").

**Done when:** the instance-host test changes an isolated component's own
configuration in the running child and the captured results follow the new
configuration, and a `replace` of it does the same, with tests.

<a id="cw-144"></a>

### Erase a source's progress with the external state a reset erases (CW-144)

**Kind:** Bug. **Area:** Core (`lib`) and database sources.
**Priority:** Medium. **Effort:** Medium.

A Reset erases a component's own state and keeps graph-owned data (spec 7.3,
CW-143). A source's resume position (for example a PostgreSQL slot's LSN) is
kept as graph-owned data, in the producer's saved port progress
(`port-progress`). When the plugin erases the external state that position
indexes (a replication slot, a consumer group, a cursor), the kept position
points into state that no longer exists.

**What remains:** for a kind that erases owned external state
(`erases_owned_state`), a Reset clears the saved resume positions and keeps
the reserved output numbers, so the source restarts from its configured
start position while its output sequence and incarnation continue. The
confirmed position must ignore subscribers' saved positions taken before the
reset. The rule is general, not per plugin.

**Evidence:** `lib/src/graph/engine/port_progress.rs` (one record holds the
resume position and the reserved output numbers; the confirmed position is
taken from subscribers' saved positions).

**Done when:** a fixture source that keeps external state restarts from its
configured start position after a Reset, its subscribers see the output
numbering continue without duplicates or gaps, with tests.

<a id="cw-145"></a>

### Erase the own state of a component reset before its construction completes (CW-145)

**Kind:** Bug. **Area:** Core (`lib`).
**Priority:** Low. **Effort:** Medium.

A Reset erases the old object's own state when DrasiLib disposes it
(`DisposeReason::Replacement` with `StateIntent::Erase`). A component whose
construction is still waiting or has failed has no object to dispose, so a
Reset of it erases nothing, and the new object finds the old state.

**What remains:** erase through the store providers' `erase_owner` and the
plugin's `OwnedStateInventory::erase`, the path orphan pruning uses. At that
point the graph engine has neither the instance ID nor a configuration that
can reach the old state; configuration management must supply them.

**Done when:** a Reset of a component whose construction failed starts the
new one from none of the old state, with a test.

<a id="cw-146"></a>

### Start and stop bootstrap providers and services (CW-146)

**Kind:** Gap. **Area:** Core (`lib`).
**Priority:** Low. **Effort:** Small.

DrasiLib starts and stops sources, continuous models and reactions, but not
bootstrap providers or services: `GraphRuntime::start_component` and
`stop_component` accept only those three roles (`lib/src/graph/runtime.rs`),
and the public API has per-role methods only (`lib_core/ops/*_ops.rs`). Drasi
Server therefore answers start and stop on its `bootstrap-providers` and
`services` collections with 501.

**What remains:** one lifecycle call by component ID that covers every role,
and the Server's collections using it.

**Done when:** a bootstrap provider and a service can be stopped and started
through DrasiLib and the Server, with tests.

<a id="cw-147"></a>

### Drop rule IDs from user-visible output (CW-147)

**Kind:** Decision to implement (D2, decided 12 December 2026: option b).
**Area:** Contracts, core (`lib`), Host SDK corpus; Drasi Server and its
VS Code extension. **Priority:** High (a decision already made).
**Effort:** Medium.

Refusals end with compatibility rule IDs such as `[M1.d]` or `[R3]`, which
name rows of a table that exists only in the coordinator's
`docs/graph-definition/compatibility-design.md`, not in drasi-core. A user
cannot look them up. The owner decided to drop them from user-visible
output.

**Evidence:**

- About 57 lines of messages carry a bracketed tag, in `lib/src/definition/compatibility.rs`
  (15), `components/contracts/src/component/description.rs:763-855` (10),
  `lib/src/definition/compile.rs` (5), `compile/inputs.rs` (6),
  `compile/recovery.rs` (5), `management/creation.rs` (3),
  `graph/recovery/producer_progress.rs` (3), `definition/error.rs` (4),
  `compile/slots.rs`, `compile/values.rs` and `compile/isolation.rs`. Find
  them with `rg '\[(M1\.[a-z]|R[0-9])\]' lib/src components --glob '!components/legacy/**'`.
- `DefinitionIssue.rule` (`lib/src/definition/error.rs:20`) is parsed back
  out of the message (`rule_of`), and the public `Rule` enum
  (`components/contracts/src/component/compatibility.rs:24`) is named
  `M1A`…`R7`, serializes as `"M1A"` and displays as `"M1.a"`.
- Tests assert the IDs: `components/host-sdk/tests/definition_corpus/check_points.rs:106`,
  `components/host-sdk/tests/orphan_pruning.rs`,
  `lib-integration-tests/tests/definition_seeding.rs`, and the expected
  refusals of 35 corpus documents under
  `components/host-sdk/tests/definition_corpus/documents/` (the
  `compatibility/m1*-*.yaml` files are named after the rules).
  `ci/check_code_names.py` does not check rule IDs.
- Drasi Server shows the rule: `src/config/validation.rs:207-219` and
  `src/instance_host.rs:184-205` assert `Some("M1.i")`; the VS Code
  extension shows it as the diagnostic code
  (`dev-tools/vscode/drasi-server/src/codelens-provider.ts:122`).
- Comments also cite rule IDs and the specification's sections; those are
  [CW-157](#cw-157).

**What remains:** remove the tags from every message and keep the rule in
words; remove `DefinitionIssue.rule` and `rule_of` (or replace the field with
a stable, descriptive reason code if the Server needs one to group issues —
decide while implementing, defaulting to removal); rename `Rule`'s variants
for what they check or make the enum crate-private; update the corpus
documents' expected refusals and rename the `m1*` documents by what they
cover; then the Server and VS Code change in the Server's own entry.

**Done when:** `rg '\[(M1\.[a-z]|R[0-9])\]'` finds nothing in production
code, no public type or field exposes a rule ID, and the corpus, Host SDK,
lib and Server tests pass with the new messages.

<a id="cw-148"></a>

### Remove the one-value persistence settings (CW-148)

**Kind:** Decision to implement (D3, decided 12 December 2026: option a).
**Area:** Contracts, core types, Garnet index plugin, schemas and corpus.
**Priority:** High (a decision already made). **Effort:** Medium.

When persistence became one capability (`594f822f9`), settings and types
that once chose between failure scopes kept a single value, which means
what omitting them means. The owner decided to remove them, and to give the
Garnet store a plain `persistent` setting.

**Evidence:**

- `recovery.failureScope`, whose only value is `processRestart`:
  `FailureScope` (`components/contracts/src/definition.rs:502`) and the
  published `failureScope` in `components/contracts/schemas/graph-definition.schema.json:1608`;
  corpus refusal documents `refusals/recovery-failure-scope-power-loss.yaml`,
  `refusals/pipes-recovery-failure-scope.yaml`,
  `refusals/admission-failure-scope.yaml`, `refusals/delivery-failure-scope.yaml`
  and `coverage/components.yaml`.
- `FailureMode { ProcessRestart }` and the one-field
  `StorageDurability { process_restart }` with `LOCAL_PROCESS_RESTART`
  (`core-types/src/interface/durability.rs:19,53,70`).
- Garnet's `durability` setting, with one allowed value, `processRestart`
  (`components/indexes/garnet/src/provider/factory.rs:62-72`, parsed at
  `:99-110`). [CR-K11](#cr-k11) records the same leftover.

**What remains:** remove `failureScope` from the definition, its schema and
every document that writes it (refuse the key as unknown); collapse
`FailureMode` and `StorageDurability` to the persistent-or-not fact the
claims already carry; replace Garnet's `durability` with
`persistent: true|false` (default `false`; `true` claims `persistence`), and
update its `CONFIGURATION.md`, the corpus documents and the ideal seeds that
use the old keys (`lib/docs/ideal-seeds/`).

**Done when:** no `failureScope`, `FailureMode`, `StorageDurability` or
Garnet `durability` remains outside `components/legacy/`; a definition that
writes `failureScope` is refused as an unknown key; a Garnet store with
`persistent: true` satisfies a persistent subscriber and one without it is
refused, with tests.

<a id="cw-149"></a>

### Use camelCase throughout the stored and published configuration record (CW-149)

**Kind:** Decision to implement (D4, decided 12 December 2026: option a).
**Area:** Contracts, core (`lib` management records), schemas.
**Priority:** High (a decision already made). **Effort:** Medium to large.

The Continuous Model rename made role and kind strings camelCase
(`continuousModel`, `bootstrapProvider`). The rest of the record still mixes
casings, against the rule that published and stored values are camelCase.
Part of the cause is that the record types are defined twice.

**Evidence:**

- `components/contracts/schemas/configuration-change.schema.json` publishes
  PascalCase values: `ConfigurationValue`'s externally tagged `Literal`,
  `Reference`, `Fallback`, `Object` and `Array`
  (`components/contracts/src/component/configuration_value.rs:12`);
  `ConnectionSetting` (`Activation`, `Capacity`, `GapPolicy`, `Retention`,
  `Subscriber`, … 18 values); `PipeCapability` (`Backpressure`,
  `DurableAcceptance`, `ExactlyOnce`, …); `ReactionCompletion` (`Accepted`,
  `Handled`).
- The stored record in `lib/src/management/record.rs` has no
  `rename_all`: snake_case keys `resource_origins` (:38), `authored_ids`
  (:221) and `authored_initial_state` (:229), and externally tagged
  PascalCase enums `IdentityBinding` (:305), `ResourceOrigin` (:325) and
  `ReferenceAddress`. It sits in `DesiredInstance.configuration` beside
  camelCase types, and `DrasiLib::desired_configuration()` makes it public.
- The same record types exist twice: `ComponentBindings`, `IdentityBinding`,
  `GeneratedFor`, `ReferenceSite` and `ResourceOrigin` in
  `components/contracts/src/configuration_change.rs:534-721` (camelCase) and
  in `lib/src/management/record.rs:265-367` (not), with hand-written `From`
  conversions both ways in `lib/src/management/change.rs`.
  `ResourceOrigin::Pipe` differs between them (`edge` against `connection`).
- [CW-139](#cw-139) (typing the change's pipes, policies and recovery) touches
  the same types.

**What remains:** have the lib record hold the contracts types directly and
delete the lib copies and the conversions; give every serialized enum and
struct in the record and the change camelCase names (`literal`,
`reference`, …); regenerate the schemas (run the contracts schema tests with
`DRASI_UPDATE_SCHEMAS=1`, as in `the_committed_configuration_change_schema_matches_the_types`)
and the corpus. There is no stored state
to migrate: keep the stored format version where it is, as the rename did.

**Done when:** a check over both committed schemas finds no PascalCase enum
value or key, the stored record serializes camelCase (a golden test), and
the lib has no second copy of the contracts record types.

<a id="cw-150"></a>

### Report a source refused at start at once, not as its subscriber's activation timeout (CW-150)

**Kind:** Bug. **Area:** Core (`lib` start and activation), Host SDK.
**Priority:** High (a misconfiguration costs five minutes and is reported
against the wrong component). **Effort:** Medium.

A source that refuses to start, for example a restartable PostgreSQL source
without a persistent `source_progress` store ("PostgreSQL source requires
its actual persistent query progress owner",
`components/sources/postgres/src/lib.rs:377`), does not fail the start
visibly. Its downstream continuous model waits for the producer to run
(`activation: requiresRunning`) and is reported only when its activation
deadline of 300 s runs out (`lib/src/config/runtime.rs:165-167`). The user
sees a timeout on the query, not the source's refusal. An earlier case of
the same shape (a coordinated PostgreSQL source with no running subscriber
blocking its start until the activation timeout) was fixed for that cause
only.

**Evidence:** reported by the lead from Drasi Server runs (13 December
2026); **Unverified:** not reproduced for this entry. Start by finding a
refusal that configuration checks let through (a plugin's construction or
`start` refusing its bound resources, as at
`components/sources/postgres/src/lib.rs:377`), give the source one
continuous query with default activation, and call `DrasiLib::start()`.

**What remains:** when a producer's construction or start fails
permanently, fail the activation waits of its subscribers at once with a
cause that names the producer and its refusal, and report it in the start
outcome. Where the refusal can be known from the definition (a factory's
`declare`), it belongs at check point 1 instead ([CW-106](#cw-106)).

**Done when:** a start with a refused source returns within the
construction deadline, naming the source and its message, both for a
direct start and for a Server start, with a test.

<a id="cw-167"></a>

### Check a builder's configuration without building the instance (CW-167)

**Kind:** Gap. **Area:** Core (`lib` builder and definition check), used by
Drasi Server. **Priority:** Medium. **Effort:** Small to medium.

Check point 1 (spec 5.5) needs the host facts an instance would start with:
its configuration store's claims, its temporary directory, predictable
component IDs, child instances and application objects. The builder works
them out itself when it builds (`lib/src/builder.rs:789`,
`HostFacts::new()…`), but there is no public call that runs the same check
on a configured builder without building it. Drasi Server's `validate`
command therefore derives the host facts a second time
(`drasi-server/src/config/validation.rs:47-57`, `host_facts`), and the two
can drift: a new host fact added to the builder is silently missing from
`validate`.

**What remains:** add a DrasiLib call that checks a configured builder
(definition, host facts, registered factories) and returns its
`DefinitionIssue`s without constructing anything, built on the same code
path as `build()`; the Server's `validate` uses it and deletes `host_facts`.

**Done when:** `validate` and `build()` refuse the same definitions with the
same issues, with a test that adds a host fact only on the builder side and
sees `validate` follow it.

<a id="cw-159"></a>

### Run the owned-state inventory through the completion transport (CW-159)

**Kind:** Bug. **Area:** Plugin SDK, Host SDK, database plugins.
**Priority:** Medium. **Effort:** Medium.

The owned-state ABI extension (used by orphan pruning) blocks a thread.
The plugin side spawns the inventory on its runtime and waits on a
`std::sync::mpsc` channel (`components/plugin-sdk/src/export/owned_state.rs:61`);
the Host side calls it synchronously, with `block_in_place` on a
multi-thread runtime (`components/host-sdk/src/plugins/factory/owned_state.rs:57`)
and otherwise blocking the current thread. There is no timeout or
cancellation, and the work is database I/O
(`components/sources/postgres/src/lib.rs`, `components/sources/mssql/src/lib.rs`,
`components/storedproc-common/src/reaction.rs:583`). On a current-thread
runtime a slow database stalls the whole instance. Every other asynchronous
ABI operation uses the operation/completion transport
(`plugin-sdk/src/export/source_schema.rs`, `export/providers.rs`).

**What remains:** move `list` and `erase` of `OwnedStateInventory` onto the
operation/completion transport, with the caller's deadline and
cancellation.

**Done when:** the inventory runs under a deadline on both Tokio flavours
without `block_in_place`, and a test with a stalled inventory shows the
instance stays responsive and the call times out.

<a id="cw-119"></a>

### Finish the subscriber follow-ups (CW-119)

**Kind:** Issue. **Area:** Core, Host SDK and database sources.
**Priority:** Medium. **Effort:** Medium.

Every source kind serves any number of subscribers, each subscriber has its
own pipe and saved position, and a returning persistent subscriber catches up
through its bootstrap request. These gaps remain:

1. **Bind-time check through relays.** Every producer with a port view is
   checked at bind, and every database source kind declares a way to catch a
   returning subscriber up. A subscriber that reaches a history-only producer
   through a stateless relay is still not refused; its relay path is caught
   up only by a re-read.
2. **Live starts take no snapshot.** A durable subscriber of a PostgreSQL
   source without `coordinatedSnapshot`, a MySQL source with
   `startFrom: position` or a SQL Server source without `barrierTable`
   subscribes through the paired provider node to be caught up, and that
   provider starts a new subscriber with the live stream, without a
   snapshot.
3. **Catch-up failures lose their type across the plugin snapshot stream.**
   History released between a catch-up's preparation and its read (a MySQL
   binlog purge race, SQL Server CDC cleanup overtaking a catch-up), and a
   catch-up on a brand-new PostgreSQL source, fail the subscriber's start
   with an untyped error instead of `PositionUnavailable`, so the subscriber
   fails to start instead of resetting. The retry then resets or fails as
   its policy says.
4. **A relay that passes nothing holds its producer's view.** A relay path
   that never passes a change keeps the port view at the path's first
   position, so filtering middleware can make a source retain history.
5. **Provider sessions are serialized** per provider node: one subscriber's
   long snapshot or catch-up delays the other subscribers' bootstraps, but
   not their live changes.
6. **Subscribing briefly pauses the source** while the graph binds the new
   edge: the other subscribers wait, and HTTP and SQLite REST writes during
   the bind get `503` with `Retry-After: 1`. The SQLite source's longer
   pause while a late subscriber takes its snapshot is [SQ-32](#sq-32).
7. **Memory queries cannot set `sourceTransactions`.** The query engine
   refuses complete source transactions on a volatile query, so memory
   subscribers of transaction sources take plain change input. Decide
   whether they should be able to.
8. **SQL Server restart after CDC cleanup.** When CDC cleanup has already
   passed the source's saved position, the restarted source fails at its
   first poll instead of resetting.
9. **PostgreSQL slot leak.** If the first subscriber is a memory query and
   the process dies before any durable subscriber finishes its snapshot, an
   extra replication slot can keep WAL until the source is erased.
10. **SQL Server snapshot cleanup trusts a dropped connection** to end its
    session. MySQL verifies that the session ended; SQL Server would need
    extra server permissions to do the same.

**Evidence:** `drasi-core/lib/src/graph/engine/port_progress.rs`
(`check_catch_up`); `drasi-core/lib/src/graph/bootstrap/provider.rs`
(`PipeBootstrapProvider::resume_producers`);
`drasi-core/components/mysql-common/src/capture/source/catch_up.rs`;
`drasi-core/components/mssql-common/src/capture/catch_up.rs`;
`drasi-core/components/mssql-common/src/capture/snapshot.rs`.

**Done when:** each item is fixed with a test, or recorded as a supported
limit in the owning guide.

<a id="cw-120"></a>

### Qualify subscribers on every supported database version (CW-120)

**Kind:** Qualification. **Area:** Database sources and Host SDK.
**Priority:** Medium. **Effort:** Medium.

The subscriber suites prove that subscribing, unsubscribing, stopping,
restarting and crashing one query never changes another query's output.
Their coverage has these gaps:

- PostgreSQL's catch-up from a temporary slot copy runs in the Rust live
  suite on PostgreSQL 16 only. Coordinated snapshots require PostgreSQL 15
  or later, and 15 and 17 have not run the Rust suite; the slot copy itself
  was checked by hand with `psql` on PostgreSQL 14 and 17.6.
- The SQL Server subscriber suites compile but have never run against a live
  server ([CW-78](#cw-78)); on an ARM machine they need amd64 emulation.
  Unverified there: catch-up, abandoning a blocked snapshot, lock release
  after a dropped connection, and the rewired live tests.
- The container fixtures keep their sources' port views in memory. No
  container fixture binds an IndexBackend store for the view, so a stored
  view that survives a crash is exercised only in the DrasiLib tests.
- The `paired_crash` suite (the Host SDK container crash suite) runs one
  subscriber per source; two-subscriber crash coverage exists only at
  library level and in the per-source crash suites. Its fault wrapper
  (`ProviderNode`) opens providers without catch-up, so its crash cases never
  exercise a catch-up.
- `clean_restart_preserves_query_generation_and_snapshot`
  (`drasi-core/lib/src/graph/runtime/tests/lifecycle.rs:757`) does not
  check the reaction's saved checkpoint, which the legacy version of the test
  checked.

**Evidence:** `drasi-core/components/sources/postgres/tests/live_transactions/subscribers.rs`;
`drasi-core/components/host-sdk/tests/{mysql_components,mssql_components}/subscribers.rs`;
`drasi-core/components/host-sdk/tests/sqlite_components/components/coordinated/subscribers.rs`;
`drasi-core/components/host-sdk/tests/paired_crash.rs` (`ProviderNode`).

**Done when:** the PostgreSQL subscriber suite runs on 15, 16 and 17, the SQL
Server suite runs against a live server, one container fixture per source
binds a stored view, `paired_crash` covers two subscribers per source and a
crash during a catch-up, and the clean-restart test checks the reaction's
checkpoint.

<a id="cw-107"></a>

### Scale the cleanup deadline for large graphs (CW-107)

**Kind:** Issue. **Area:** Core lifecycle.
**Priority:** Medium. **Effort:** Small to medium.

Each component's stop has its own cleanup deadline, 5 seconds by default, but
a graph stops all its components at once. In a large graph the stops compete
for the same threads, so a component that stops in milliseconds on its own
can miss its deadline. The test `publication_tests::control_latency` stops
graphs of 16, 1,024 and 4,096 nodes; the 4,096-node case timed out in debug
builds until the test raised the deadline to 60 seconds.

**What remains:** decide whether the deadline should cover the whole stop
rather than each component, scale with graph size, or be documented as a
setting large deployments must raise (`DrasiLib::builder().with_cleanup_timeout_ms`,
`drasi-core/lib/src/builder.rs:674`). **Unverified:** whether release builds
of realistic graphs hit the default.

**Example:** an application with 4,000 components calls stop; some components
report a cleanup timeout even though each would have stopped promptly.

**Evidence:** `drasi-core/lib/src/graph/component/lifecycle.rs:29`
(`DEFAULT_CLEANUP_TIMEOUT`); `drasi-core/lib/src/graph/runtime/events.rs:299`
(the test's 60-second override).

**Done when:** stopping a 4,096-node graph with default settings succeeds in
debug builds on both Tokio flavours, or the limit is documented with
guidance, and the test runs with the default deadline.

<a id="cw-169"></a>

### Hold starts for an unbound connection between built components that wait for it (CW-169)

**Kind:** Investigation. **Area:** Core (`lib` reconciliation and start order).
**Priority:** Medium. **Effort:** Medium.

Reconciliation starts nothing while a connection in the same part of the
graph, whose endpoints are built, is still to be bound (spec 7.7;
`checks::Rule::StartAfterBinds`). `dependencies::connecting`
(`lib/src/graph/engine/controller/dependencies.rs:198`) decides which
components that holds, and it takes an endpoint as built only when its
realization is `Created`. A built component is published as `Blocked` while
a required connection of its own is unbound
(`lib/src/graph/engine/controller/completion.rs:165-173`), so a connection
whose two endpoints are both built and both `Blocked` is not counted and
holds nothing.

**Example:** a merge adds a producer and two subscribers. The second
subscriber finishes construction while the first subscriber's connection is
being bound. At the end of that reconciliation the producer and the second
subscriber are both `Blocked` on the remaining connection, `connecting`
returns nothing, and the reconciliation goes on to its start step. Nothing
starts early there, because the producer is not `Created` and its
subscribers require it running. **Unverified:** whether another shape lets
a component start early, for example a fully bound subscriber that does not
require its producer running, in the same part of the graph as such a
connection.

**Evidence** (13 December 2026, found while fixing a start group that left
a reconciliation waiting for its deadline): a unit test, not kept, built a
producer with two subscribers, published the producer and the second
subscriber as `Blocked` with the second connection `Declared`, and got an
empty set from `connecting`. Taking a `Blocked` component as built when it
has its object and no pending creation made that test pass, and DrasiLib's
own tests passed with it, but `drasi-instance-host::processes
a_rebuild_in_the_parent_cascades_into_a_child` then failed 5 of 12 runs
("the instance does not settle: 5 incomplete updates", every component
running); it passed 10 of 10 without the change. The change was not kept.
**Unverified** cause: `defer_startup`
(`lib/src/graph/engine/controller/reconcile/execute.rs:808`) queues only
members whose realization is `Created`, so a held member that is still
`Blocked` loses the start a start group would have queued for it
(`lib/src/graph/engine/controller/start.rs:213`, the not-created outcome),
including a forced one that an update may wait for.

**What remains:** reproduce an early start in a run, or show that none can
happen. If one can, count such a connection in `connecting` and keep each
held member's start, forced or not, until the connection binds, so that an
update waiting for that start still completes. A test of this must wait on
published state (`GraphControl::observed`):
`test_support::reconciliation::harness::settle` sends the controller a
command each time it looks, which advances work that would otherwise wait.

**Done when:** `connecting` holds the components connected to an unbound
connection whose endpoints are built, whatever realization they publish,
with a unit test; the instance-host rebuild tests pass in repeated runs;
and the ordering checks pass across the definition corpus.

<a id="cw-115"></a>

### Treat a retrying reaction as running at instance start and shutdown (CW-115)

**Kind:** Issue. **Area:** Core lifecycle (`DrasiLib`). **Priority:** Medium.
**Effort:** Small to medium.

A reaction that is retrying a transient delivery failure is running: its lifecycle
is `Running`, its health `Degraded`, and the graph keeps retrying the same input
until it is delivered. Two instance-wide operations report it as failed:

- `DrasiLib::start()` returns a `PartialStartError` ("managed components did not
  all become ready: starting managed component '<name>' (<id>) failed during
  Processing") when a reaction's first delivery fails transiently while start waits
  for readiness. The instance stays running and the reaction recovers on its own,
  but a second `start()` fails with "Server is already running".
- `DrasiLib::shutdown()` while a reaction is retrying returns an error carrying the
  reaction's last transient failure ("instance shutdown failed: shutting down
  computation graph: … failed during handle: transient delivery failure …"),
  although cleanup completes (`ShutdownOutcome::completion` is `Complete`).
  Stopping only that reaction with `GraphControl::stop_components` during its retry
  wait reports `StopOutcome::Stopped`. **Unverified:** which step of the
  shutdown stop turns the recorded retryable failure into a stop failure.

**What remains:** define how start and shutdown treat a retrying reaction,
consistently with `stop_components`: start should not report a running,
retrying reaction as a startup failure, and shutdown should report an undelivered
held input as a distinct outcome rather than as a component failure.

**Example:** in the developer guide's webhook lesson, stopping the receiver,
saving a low quantity and pressing Ctrl-C makes Stockroom exit with the
webhook's connection error.

**Evidence:** `drasi-core/lib/src/lib_core.rs:600-616` (managed readiness during
start); `drasi-core/lib/src/graph/instance.rs:252-293` (`finish_driver`
collects stop-report failures); `drasi-core/lib/src/graph/engine/reaction_batching.rs:462-476`
(an interrupted retry); `drasi-core/lib/tests/pipes/reaction_delivery_failures.rs:313-352`
(`stop_during_retry_backoff_exits_without_waiting_for_it`). Both behaviors were
reproduced with a test reaction that always fails transiently, and the shutdown
case also with the HTTP reaction.

**Done when:** start does not report a retrying reaction as a startup failure,
shutdown during a retry reports a documented outcome consistent with
`stop_components`, and tests cover both.

<a id="cw-116"></a>

### Add constructed bootstrap providers to DrasiLib batches (CW-116)

**Kind:** Improvement. **Area:** Core public API. **Priority:** Low.
**Effort:** Small.

`ComponentBatchBuilder` adds constructed sources, continuous models, reactions and
services, but it has no method for a constructed bootstrap provider, the fifth
component role. Within `DrasiLib` a provider node must come from a factory
specification (`component`), although the standalone `GraphBuilder`
accepts constructed providers (`bootstrap_provider`).

A second gap of the same API: an application reaction added to a batch
(`ApplicationReaction::channel`/`callback`, `lib/src/application/reaction.rs:181`)
cannot declare a snapshot input. Only a reaction added through a definition
and its constructor can (`ApplicationConstructor::snapshot_input`,
`lib/src/application/constructor.rs:86`), so a batch-built reaction never
receives its inputs' current contents at start.

**Evidence:** `drasi-core/lib/src/graph/instance/components.rs:45-73`;
`drasi-core/lib/src/graph/engine/builder.rs:215`.

**Done when:** `ComponentBatchBuilder` accepts a constructed bootstrap provider,
a test connects one over a bootstrap edge, and the developer guide's bootstrap
chapter shows it; and a batch-built application reaction can declare a
snapshot input, with a test.

<a id="cw-114"></a>

### Reject label selections on query inputs when the query is accepted (CW-114)

**Kind:** Issue. **Area:** Core query assembly and management validation.
**Priority:** Low. **Effort:** Small.

A query input can still carry `nodes` and `relations` label selections. Queries
read only graph inputs, so a label selection is never valid: the query's
declaration fails at assembly with "query input label selection belongs in the
graph, not in query inputs". The declaration is still accepted first, so an
API (such as Drasi Server's) can answer 200 for a query that can never start.

**Example:** learning-drasi-server's Curbside Pickup tutorial: adding `nodes` to
a query-to-query input is accepted, then the query fails to construct.

**Evidence:** `drasi-core/lib/src/graph/query/pipeline.rs:378` (`build_inner`,
query input checks); tests in `lib/tests/recovery/bootstrap_failure_e2e.rs` use the
failed declaration as their fixture.

**Done when:** `QueryConfig` validation rejects input label selections when the
query is accepted, with the same message; the `nodes` and `relations` input
fields are removed or documented as unsupported; a test covers it.

<a id="cw-44"></a>
<a id="hosting-connectors-server-and-examples"></a>
<a id="current-required-family-boundary"></a>

### Finish the remaining data connections (CW-44)

**Kind:** Issue/integration. **Area:** Core, Server.
**Priority:** High for required families. **Effort:** Very large.

The families below had legacy plugins and have no plugin yet. They were dropped
when the legacy model was removed; their legacy crates and examples are kept for
reference in [`components/legacy/`](../../components/legacy/README.md) and do
not build. A deployment that needs one of them cannot run on current Core until
it is ported.

| Kind | Families without a plugin |
|---|---|
| Sources | `kafka`, `kubernetes`, `oracle`, `neo4j`, `gtfs-rt`, `here-traffic`, `hyperliquid`, `ris-live`, `sui-deepbook`, `open511`, `cloudflare-radar`, `dataverse`, `websocket`, `platform` |
| Bootstrap providers | `kafka`, `kubernetes`, `oracle`, `neo4j`, `gtfs-rt`, `here-traffic`, `open511`, `cloudflare-radar`, `dataverse`, `platform`, `scriptfile` |
| Reactions | `a2a`, `aws-sqs`, `azure-storage`, `dashboard`, `eventgrid`, `file`, `loki`, `mcp`, `platform`, `rabbitmq` ([reactions without a plugin](#plugin-legacy-reactions)) |
| Secret stores and identity providers | keyring and Azure Key Vault secret stores; AWS and Azure identity providers ([CW-118](#cw-118)) |

`noop` needs no port. `here-traffic` and `open511` were never published.

Three plugins were added on `main` after this branch diverged and are not on
this branch at all, not even under `components/legacy/`: the Salesforce source
(`main` #993, `7a870e98a`, with durable recovery and a getting-started
example), the Temporal reaction (#992, `59064d800`, with an order lifecycle
demo) and the Durable Task Scheduler reaction (#994, `7b081d8d1`, with .NET
integration tests). They are written for `main`'s plugin SDK, so each needs a
port to the plugin model. Merging this branch into `main` as it is removes
them. **User decision**, before this branch replaces `main`: port each one, or
leave it out of the release.

**What remains:**

- Decide for the three `main`-only plugins above, and port the ones kept as
  described below.
- Decide, per family (decision Source D-14, and [Reaction D-7](#reaction-d-7) for
  reactions), whether it is ported or retired, starting with the families a
  Drasi Server deployment or tutorial requires (Kafka and Kubernetes).
- Port each chosen family as a separate, reviewable change: a source, its
  bootstrap provider sharing element identity through a `*-common` crate, a
  `source_schema_reader` where the system has a catalogue, the documents the
  [source guide](../../components/sources/STANDARD.md) requires, and an
  example under `examples/lib/` replacing the one in `components/legacy/examples/`.
  Delete the legacy copy once the plugin exists.
- Compare each port capability by capability with its legacy crate and carry
  over its useful tests; the legacy findings in the
  [existing-code review](#code-review-plugins) (for example CR-P06, CR-P07,
  CR-K13, CR-K14) are inputs to the port, not open defects.

**Constraints:** keep what already works in the plugins: HTTP bootstrap,
adaptive batching, multi-item gRPC delivery, output templates, SSE snapshot
readers, gRPC TLS/mTLS, HTTP/gRPC ingress authentication and durable admission,
and the PostgreSQL/MySQL/SQLite slices. HTTP REST bootstrap does not establish
an atomic snapshot/live cut, and event-only reactions must not advertise replacement
or completion guarantees they do not implement. This work adds no public
DrasiLib SQL API.

Per-plugin work is listed under [Sources](#sources) and [Reactions](#reactions).
Real-service, discovery, security-boundary and static/loaded conformance tests
are in [CW-41](#cw-41), restart coverage in [CW-14](#cw-14), and the SQL Server
environment gate in [CW-78](#cw-78).

**Example:** a Drasi Server configuration with a `kafka` source has no plugin
factory to select.

**Done when:** every required family exists as a plugin and a capability
comparison with its legacy crate finds nothing working that was dropped, its
[component qualification](#cw-41) and
[Server acceptance](../../../drasi-server/docs/remaining-work.md#sw-21) pass,
and every family not ported has a recorded retirement decision. Skipped cases
and matching test counts are not proof.

<a id="cw-18"></a>

### Keep saved data and retries unambiguous (CW-18)

**Related review findings:** [CR-C10](#cr-c10), named-timezone representation,
and [CR-P18](#cr-p18), redb WAL format refusal. These inform explicit format
contracts; they do not require automatic migration of old state.

**Kind:** Format/release improvement. **Area:** Core contracts, storage, SDK/Host.
**Priority:** High. **Effort:** Medium to large.

Saved and transmitted records must say clearly which fields identify a request,
result or configuration, and an old or damaged record must fail with a clear
reason. Otherwise a harmless formatting change can make a retry look like new
work, or an old record can look like corruption.

**What remains:**

- Audit current saved and wire formats and list, for each, which fields are
  identity and which are diagnostics or formatting.
- Read the version or header before decoding the rest of the record, so an
  unsupported version is reported as such. Today the envelope codecs decode the
  whole current frame layout first and only then compare the version
  (`drasi-core/components/contracts/src/wire/codec.rs:153-162`,
  `.../wire/binary_codec.rs:78-82`). Records with their own embedded versions, such
  as the time-merge snapshot (`Saved { version: 2, .. }` in
  `drasi-core/lib/src/graph/continuous_models/time_merge/recovery.rs:52-58`), need the
  same check.
- State, per format, whether an unsupported version is upgraded, refused or
  reset. Golden bytes, identity and malformed-record tests are in
  [CW-41](#cw-41).

**Example:** an envelope written by an older layout whose fields differ fails
with a JSON or MessagePack decode error, not "unsupported computation envelope
format version", so an operator cannot tell an old record from a corrupt one.

**Done when:** restarts and retries in the current format keep their identity,
and incompatible records are rejected with a version error without silently
resetting valid state.

<a id="cw-19"></a>

### Reject excessively deep data safely (CW-19)

**Kind:** Hardening. **Area:** Core contracts, codecs, providers, network
sources. **Priority:** High where input could terminate the process.
**Effort:** Large.

Very deeply nested input can exhaust the call stack while being parsed,
converted or dropped, which aborts the whole process rather than failing one
request. Envelope lineage is already bounded (1,024 entries,
`MAX_LINEAGE_DEPTH` in `drasi-core/components/contracts/src/wire/envelope.rs:234`),
and lineage is destroyed iteratively. Nested data values are not.

**What remains:**

- Audit every decoder and value conversion that accepts external data and set
  an explicit, documented nesting limit. Current state:
  - XML webhook bodies and other network-source input are tracked in
    [NET-10](#net-10).
  - Unverified: JSON (`serde_json`) and YAML (`serde_yaml`) parsing stop at
    their library default of 128 levels, protobuf (`prost`) at 100 and
    MessagePack (`rmp-serde`) at 1,024. Drasi neither sets nor documents these
    limits, and whether 1,024 levels of recursive conversion and drop fit in a
    plugin thread's stack has not been tested.
- Make dropping a deeply nested value safe after an error or cancellation.
- Add malformed-input tests for each source format (JSON, XML, YAML, protobuf
  `Struct`, MessagePack). Decoder, drop and allocation qualification is in
  [CW-41](#cw-41).

**Example:** a 1 MiB XML webhook body made of about 150,000 nested `<a>`
elements fits under a `maxMessageBytes` of 2 MiB, parses without error, and
then recurses once per level while being converted and dropped.

**Done when:** each supported input format has a documented depth limit, and
over-deep input fails that request with an error instead of overflowing the
stack.

<a id="cw-66"></a>

### Retire mitigated dependency paths (CW-66)

**Kind:** Dependency remediation. **Area:** Core and affected consumers.
**Priority:** Medium for upstream replacements; reassess before expanding usage.
**Effort:** Depends on compatible upstream releases.

A few dependencies with published security advisories (RustSec) remain because
no compatible patched release exists. Each is used in a way the advisory does
not affect, or is wrapped by a safeguard, but those boundaries break if usage
changes.

| Retained dependency | Where | Why it is acceptable now |
|---|---|---|
| Azure Core 0.20 | test-infra e2e framework and `arn` tool | Per-call transport safeguards keep SDK signing/TLS and redact authorization before logging. Core no longer builds the Azure Storage reaction or its Azure Core 0.21 and quick-xml 0.31 path. |
| RSA 0.9 | MySQL | Only public-key OAEP encryption is used, not the affected private-key operations. |
| zstd 0.13 / zstd-safe 7 | MySQL | Only read-side decoding is used, not the affected context reuse, write, dictionary or multithreaded operations. |
| ZIP 0.6 | Server and test-infra build tooling | Only extracts the bundled Swagger UI archive, never user archives. |
| Old `rand` | Transitive | The advisory's logging feature is disabled. |

**What remains:**

- Adopt patched Azure Core and MySQL compression releases once they are
  compatible, and remove the corresponding safeguards. An Azure Storage
  reaction plugin ([LR-06](#lr-06)) starts on a current SDK.
- Re-audit before using any of these libraries in a new way; the safeguards
  cover only the current uses.
- Do not add advisory exceptions or weaken allocator/license rules just to make
  a scan pass. Raw audit scans in Core, Server and test-infra still report
  these findings.

**Example:** using the MySQL compression library for write-side compression
would fall outside the read-only boundary and reopen the zstd advisory.

**Done when:** each retained path is replaced by a patched release, or a scan
shows no advisories other than ones with a documented, still-valid boundary.

<a id="cw-22"></a>

### Make errors explain what happened and what to do (CW-22)

**Related review findings:** [CR-L03](#cr-l03) and [CR-A01](#cr-a01) are
resolved; [CR-D02](#cr-d02) is misleading propagation documentation.

**Kind:** Issue/audit and API improvement. **Area:** Core, Server, UI.
**Priority:** High. **Effort:** Large.

**Cleanup pass (done):** Wave K takes the code part: the `expect`/`panic!` audit, typed causes, fabricated edge identifiers, [CR-L03](#cr-l03) and [CR-A01](#cr-a01). The Server and UI wording and the `DependencyStoppedError` decision stay here.

When something fails, a user should be able to tell which component failed,
what stopped, what was saved or left unfinished, whether cleanup failed, and
what is safe to retry. The same failure should read the same way in the
library, Server, UI, logs and monitoring.

**What remains:**

Wave K's audit and Wave N (review 3) removed the reachable panics,
fabricated edge identifiers and flattened causes they found. Left:

- **Invariant `expect`s in the graph** (Wave K decision 3). About 190
  `expect`/`unreachable!` calls in 54 production files of `lib/src/graph`
  are documented `// INVARIANT:` allows. Turn them into
  `GraphError::Internal` returns, which Wave N added for this.
- **Wide lint allows.** 27 function- or module-level
  `#[allow(clippy::expect_used | unreachable | panic)]` attributes cover more
  than 60 lines each: mostly the graph controller (`launch_guarded`,
  `handle_command`, `execute_reserved`, `complete`, `deploy`, `cleanup` and
  the stop paths), `graph/query/pipeline.rs` (`build_inner`),
  `graph/engine/reaction_batching.rs`, and the Host SDK's `construct` and
  `resolve_with_dependencies`. Their invariant sits in an assignment, a tail
  expression or a `select!` body, where a statement-level allow is not
  accepted; narrowing them needs restructuring or the `Internal` returns
  above. The plugin SDK's test-support `memory` module keeps its module allow
  (Wave K decision 2).
- **Host SDK callback tables.** 12 `expect("validated")` calls remain in
  `components/host-sdk/src` (release and `Drop` paths, allowed by Wave K
  decision 4). Make the tables checked types (for example a
  `checked_table!` macro) so they go.
- **Causeless error variants.** `IndexError::CorruptedData` has no cause
  field, and 17 `map_err(|_| IndexError::CorruptedData)` sites drop theirs;
  adding one changes `core-types` and every index backend. Other unit
  variants do the same, for example `EvaluationError::ParseError` at
  `core/src/evaluation/expressions/unary.rs:564`, which drops the
  `ParseIntError`.
- **Errors as strings across APIs:** `drasi_plugin_sdk::transport::Failure`
  (`Failure::failed(String)`), `TemplateError`'s `String` variants, and the
  SQL Server snapshot's `operation_error: Option<String>`, re-raised with
  `anyhow::bail!("{error}")` (`mssql-common/src/capture/snapshot.rs:211,225,228`).
- **`VariableValue` indexing.** `IndexMut` panics like
  `serde_json::Value`'s (`core-types/src/evaluation/variable_value/index.rs`,
  Wave K decision 8). Add a `try_` API if callers need one.
- For queries running as plugins, check that a plugin-owned Rust cause
  can still be found through `DrasiError::downcast_ref` and is explained
  clearly in Server and UI output. A correct reset refusal does not prove this.
- Keep using `DrasiError::classification()` and typed causes
  (`drasi-core/lib/src/error.rs:212-240`); do not replace them with string
  matching. Cross-surface error and typed-cause tests are in [CW-10](#cw-10).
- Decide whether to implement `DependencyStoppedError`. `lib/AGENTS.md` and
  the maintainers guide describe it, but nothing constructs it. The cleanup
  pass corrects the docs; implementing it is this entry's decision.

**Example:** a query plugin fails with a typed storage error. The Server API
should return a response that names the query, says the storage is intact and
the operation can be retried, instead of a generic "internal error" string.

**Done when:** a user can diagnose and recover from the selected failures
without guessing from a generic error, and a rejection is never reported as
successful work.

<a id="cw-23"></a>

### Make live status and log updates reliable (CW-23)

**Related review finding:** [CR-L02](#cr-l02) distinguishes existing log-loss
counts from their unverified exported-metric integration.

**Kind:** API improvement. **Area:** Core, Server, SDK/Host.
**Priority:** High. **Effort:** Medium to large.

Clients that follow component status, events or logs can fall behind or
reconnect. They need to know when they missed updates and how to get the
current state, and an old subscription must never report a replacement
component as the one it was following.

**What remains:**

- Define slow-reader and reconnect behaviour for status, event and log
  subscriptions: missed updates are detected and a current snapshot can be
  fetched.
- Keep instance identity in every update, and release observer state when the
  component that owns it is removed.
- Document the snapshot/changed acknowledgement contract for progress
  observers so clients do not busy-loop without consuming a snapshot.
- State in the API docs that coalesced status is not a full event log.
  Observer handover, acknowledgement, callback and reconnect tests are in
  [CW-10](#cw-10).

**Example:** the documented log loop for `subscribe_source_logs_by_id`
(`drasi-core/lib/src/lib_core/ops/source_ops.rs:386`) is
`while let Ok(log) = receiver.recv().await { ... }`. When the reader falls
behind, the broadcast receiver returns `RecvError::Lagged`, the loop ends, and
the client silently stops receiving logs.

**Done when:** readers either receive the required updates or are explicitly
told to refresh, and an old reader cannot report a replacement as its old
component.

<a id="cw-17"></a>

### Make components stop their own background work (CW-17)

**Kind:** Ownership audit/hardening. **Area:** Core, components and providers.
**Priority:** High. **Effort:** Medium to large.

**Cleanup pass (done):** Wave K, with one worker-ownership model for all plugins.

If a component starts a task, thread or connection that nothing owns, that work
can keep running after the component stops or is removed. It can then hold
resources a replacement needs or act on stale state.

**What remains:**

- Known case: the core engine's optional `parallel_solver` feature spawns
  tasks that nothing owns (`core/src/path_solver.rs`, two `tokio::spawn`
  calls). The owner decided to keep the feature; its tasks must be owned and
  joined. The bridge source's and SQL Server CDC's bare spawns were fixed in
  Wave K.
- Audit components and providers that create their own tasks, threads or
  connections. Take ownership before starting them and keep it until the work
  has really ended, including during failed startup and cancellation.
- Cover blocking storage work that was already submitted and construction
  results that were rejected.
- The cleanup/leak distinction is verified in [CW-08](#cw-08).

**Example:** the legacy PostgreSQL bootstrap provider detached its connection
driver with `tokio::spawn` and never joined it, and the legacy SQLite provider
ran its table scan in `spawn_blocking`, so cancelling the bootstrap left the scan
running. Audit the plugins for the same patterns.

**Done when:** a stopped or removed component leaves no unowned background
work that can affect a replacement or keep its resources busy.

<a id="cw-33"></a>

### Reclaim bookkeeping left by removed components (CW-33)

**Kind:** Long-running resource improvement. **Area:** Core graph bookkeeping.
**Priority:** Medium. **Effort:** Medium to large.

The computation graph keeps a slot for every component ever added, so a
long-running graph that keeps adding and removing components grows without
bound even if the number of live components stays constant.

**What remains:**

- Measure repeated add/remove cycles in one long-running graph.
- Reclaim or reuse node and component slots that no pending work or cleanup
  still references. `Graph` stores `nodes` and `components` in
  `Vec`s indexed by stable runtime indices that survive removal
  (`drasi-core/lib/src/graph/engine.rs:133-135`); new components are
  always pushed (`.../graph/engine/addition.rs:1120-1121`).
- Any reuse must use generation-checked handles, so a delayed request for an
  old component cannot reach its replacement, and must account for retained
  cleanup and job references.

**Example:** a Server that adds and removes one short-lived query per minute
holds about 525,000 dead slots after a year, although only a handful of
components are live.

**Done when:** a stable number of live components does not accumulate entries
indefinitely, and delayed old requests cannot affect new components.

<a id="cw-29"></a>

### Finish memory limits for saved queues and results (CW-29)

**Related review finding:** [CR-K12](#cr-k12), fixed backend buffer sizes. Its
limits are distinct from the queue budgets below.

**Kind:** Capacity improvement. **Area:** Core queues, retained state and providers.
**Priority:** Medium. **Effort:** Large.

Several places that hold data in memory have no byte limit, so a slow subscriber
or a large result can grow memory until the process is killed. Each kind of
buffer needs its own limit; no single existing limit bounds total memory.

**What remains:**

- Add byte limits for shared transactional queues, saved output and current
  result rows. Shared transactional QoS journals refuse a byte budget today
  (`drasi-core/lib/src/graph/pipe/qos.rs:179`, `qos/open.rs:188-190`).
- Reserve capacity before processing commits, and define what happens to an
  oversized input or when a buffer is full.
- Keep these limits distinct: encoded-envelope admission quotas, payload-cache
  bounds, receipt/progress metadata, backend buffers and current-result state.
- Add an optional total in-flight byte budget for the HTTP and gRPC sources
  ([NET-11](#net-11)).

Existing optional byte budgets for FIFO, retained and non-shared QoS stores
(`drasi-core/lib/src/graph/pipe/retained_store.rs:134-145`,
`.../graph/pipe/qos.rs`) and paged payload caches are already
implemented. Query snapshot/history paging removes whole-response transport
caps, not result-memory limits. Splitting one oversized item is
[CW-76](#cw-76).

**Example:** a query with a slow subscriber on a shared transactional journal
keeps accepting input; the journal's retained entries grow with no byte limit
until the host runs out of memory.

**Done when:** the selected limits hold through slow subscribers, cancellation
and restart, and work that cannot be retained safely is refused instead of
accepted.

<a id="cw-28"></a>

### Reduce unnecessary disk work and growth (CW-28)

**Kind:** Storage/concurrency improvement. **Area:** Core retained, QoS,
delivery and merge stores. **Priority:** Medium. **Effort:** Medium to large.

Some stores rewrite their whole state, or many small records, for every change.
This costs disk I/O proportional to total state rather than to the change, and
can leave obsolete records behind.

**What remains:**

- Measure full-state rewrites, repeated reads, small writes and obsolete stored
  records, specifically:
  - time-merge persistence, which re-encodes every buffered envelope on each
    save (`drasi-core/lib/src/graph/continuous_models/time_merge/recovery.rs:52-67`);
  - whole-metadata rewrites of QoS and delivery ledgers;
  - receipt, cursor and head updates;
  - per-item acknowledgement and decode work.
- Where measurements justify it, use per-entry or per-stream records, safe
  write coalescing and shorter journal locks.
- Keep transaction ownership, crash recovery and subscriber membership atomic;
  do not release a lock early if that breaks the commit protocol. `Busy` is
  bounded admission, not loss; keep explicit caller retry and backpressure.
- Reproduce older storage reports before treating them as bugs. Retained and
  QoS batch receive already exist; the open question is persistence and
  acknowledgement cost.

**Example:** a time merge holding 10,000 buffered events re-encodes and writes
all 10,000 each time one event is admitted or released.

**Done when:** selected workloads show lower storage cost or bounded growth
without changing results, recovery or independent query retention choices.

<a id="cw-32"></a>

### Remove measured repetition from data processing (CW-32)

**Related review findings:** [CR-P10](#cr-p10), Garnet's intermediate
serialization model, and [CR-K10](#cr-k10), whole-set next-member scans.

**Kind:** Measured performance improvement. **Area:** Core processing, codecs and pipes.
**Priority:** Medium. **Effort:** Medium.

The processing path repeats some work for each event: encoding just to
measure or validate, re-hashing, rebuilding metadata and rescanning history.
Removing measured repetition lowers CPU cost without changing results.

**What remains:**

- Profile and remove significant repetition in: codec round-trips used only
  for validation or size measurement (for example
  `BinaryEnvelopeCodec::encoded_size` serializes the whole frame to count bytes,
  `drasi-core/components/contracts/src/wire/binary_codec.rs:70-76`);
  progress-map cloning; payload copies; per-event port parsing and hex
  formatting; repeated lock acquisition; boxed futures.
- Replace idle polling with owner notifications where practical, and measure
  peer-handler wake fan-out and shared-queue head-of-line delay. Known polls
  (review 3, Wave N): the instance host's owner thread polls its child
  processes (`supervisor.rs`, no async wait exists for a
  `std::process::Child`) and its `Drop` polls for up to 2 s; the instance
  host's 20 ms select tick, 100 ms queryability grace and
  `JOURNAL_DRAIN_POLL` (5 ms, `instance-host/src/host.rs`); SQLite's re-read
  check and snapshot `route()` wait for an OS file lock, which raises no
  event; the MySQL `PROCESSLIST` check and the SQL Server CDC-barrier wait
  poll server state.
- Use existing batched and polling paths before adding a fast-path API.
- Cache only data whose identity is truly stable: encoded size and validation
  can depend on branch-specific annotations, not just the immutable payload.
- Profile actual outbox reads and commit topology rather than assuming every
  read clones all history or every output needs its own transaction. Keep
  ordering, contiguous completion and independent subscriber obligations.
- Query-boundary optimizations should follow [CW-79](#cw-79)'s measurements.
- Garnet's live query results have no ordered index: every page read
  (`read_page` in `drasi-core/components/indexes/garnet/src/live_results.rs`)
  fetches all row signatures with `HKEYS`, sorts them and then reads the
  page's rows one round trip each. Keep the signatures in an ordered set, or
  read rows in batches, if measurement shows the cost.

**Example:** an envelope that is size-checked at admission and again at a
retained store is fully serialized twice before it is ever written.

**Done when:** measured processing cost falls while output, identity, replay
and failure behaviour stay the same.

<a id="cw-118"></a>

### Port the remaining provider plugins (CW-118)

**Kind:** Improvement. **Area:** Core plugins. **Priority:** Medium.
**Effort:** Small to medium per provider.

Secret stores, identity providers and index providers are provider plugins: one
provider role (`ProviderFactoryMetadata` with a category, protocol and
configuration version), the `drasi_plugin_providers` extension
for secret stores and identity providers (static and dynamic), and in-process
`IndexProviderFactory`s for indexes (static only). Recipes name providers by
kind (`secretStore`, `identity`, `indexes`); an instance can have several named
secret stores; identity providers deliver username/password, token and
certificate credentials at START and on demand (`HostServices::credentials`,
`HostCredentials`). Ported: the file secret store (`drasi-secret-store-file`),
the test identity provider (`drasi-identity-test-fixture`) and the RocksDB and
Garnet index providers (the `plugin` module of `drasi_index_rocksdb` and
`drasi_index_garnet`).

Design rules:

- The credential service is bound at construction like every other Host
  service. On-demand requests are allowed from START until STOP completes and
  during an erasing DISPOSE, never in INITIALIZE.
- An identity provider lives as long as its resource; rotating its own secret
  takes a recipe change (recreate) or a provider that re-reads its source.
- The `configuration` recipe does not fall back to a host secret store; secret
  references name a `secretStore` resource.
- Unpaired bootstrap providers receive no identity; paired ones use their
  source's.
- The typed index factory lives in the SDK behind the optional `indexes`
  feature, which links `drasi-core`; dynamically loaded plugin builds keep it
  off, so index providers cannot be loaded dynamically.

**What remains:**

- Port the keyring and Azure Key Vault secret stores and the AWS and Azure
  identity providers to provider plugins in `components/secret_stores/` and
  `components/identity/`. Their legacy crates are in
  `components/legacy/{secret_stores,identity}/` for reference; carry over the
  test fixes in [CW-83](#cw-83).
- Add identity to unpaired bootstrap creation (`BootstrapCreateRequest`) when
  a ported provider needs it, and a `recreateOnActivation` identity flag if a
  port needs per-activation provider construction.
- Run a container-backed delivery reaction (for example the MySQL stored-procedure
  reaction) end to end with a bound identity; current coverage binds identity to
  the activation fixture reaction through a graph and the delivery reaction creation path.
- Optional: zeroize credential and secret buffers after use.

**Done when:** the keyring, Azure Key Vault, AWS and Azure providers exist as
provider plugins with tests through the real provider code.

<a id="cw-34"></a>

### Split the controller and simplify the management code (CW-34)

**Kind:** Maintainability improvement. **Area:** Core graph/query/pipe management.
**Priority:** Medium. **Effort:** Medium to large.

**Cleanup pass:** Wave L.

A small number of very large modules own graph construction, live changes,
reconciliation, recovery and shutdown together. That makes ownership and state
transitions hard to follow and lets similar logic drift apart. This item
reduces that risk in small, protected steps. It is not a rewrite and is not a
substitute for any defect fix. It is the last step of the
[codebase health](#codebase-health) work.

**What remains:**

- Done in Wave L: `graph/engine/controller.rs` is split by responsibility
  into `graph/engine/controller/`.
- Slim query hosting. It is about 8,000 production lines although queries are
  plugins: `runtime/graph_query.rs`, `runtime/query_assembly.rs`,
  `query/api.rs`, `query/scheduling.rs` and the output
  catalogue (`output/catalogue.rs`), all under `lib/src/graph/`. Decide what
  belongs in the query plugin or `drasi-query-common` and what DrasiLib must
  keep.
- Decide whether DrasiLib needs two durable-pipe mechanisms: the QoS journal
  family (`graph/pipe/qos.rs` and `graph/pipe/qos/`, about 5,600 lines) and
  the retained pipe and store (`graph/pipe/retained.rs`,
  `graph/pipe/retained_store.rs`, about 1,800 lines).
- Gather recovery, which is spread across features: `graph/recovery.rs` and
  `graph/recovery/` (about 3,900 lines) and `graph/engine/recovery.rs`, plus
  the middleware, time merge and QoS pipe recovery modules.
- Decide whether the time merge (about 1,800 lines) and the transaction
  continuous model (about 1,000 lines) belong in DrasiLib or in plugins, and
  whether observability (about 5,200 lines, much of it plugin span and
  telemetry bridging) can shrink.
- Share one event/completion dispatch path between the main controller loop and
  the reconciliation waits, keeping the current resource, peer and control
  servicing.
- Move operation groups, reservations, connection/control state and shutdown into
  explicit state types with one owner each. Make the relationship between a
  component's slot and its reported status explicit, and share
  relationship-policy predicates instead of adding new registries.
- Factor duplicated commit/recovery steps out of the controller, reconciler,
  management runtime and Host processing modules. Share receiver,
  acknowledgement and retention-window logic only where the contracts are the
  same.
- Keep structural validation in one place. `DesiredTopology::validate_structure`
  and graph building both go through `reconcile::validate_definition`; new
  checks belong there, not in a caller. Absent dependencies remain valid waiting
  declarations. Generated/property checks that all entry points agree are
  [CW-10](#cw-10).

Query definition, evaluator setup, result state, publication and recovery
helpers are already shared in `drasi-query-common`; do not move the evaluator
into the Host or extract those again.

**Example:** A change to how a completed operation is reported currently has to
be made in both the controller's event loop and the reconciler's waits
(`tokio::select!` loops in `controller/event_loop.rs` and
`controller/reconcile/waits.rs`) and kept
consistent by hand.

**Evidence (current sizes):**

- `drasi-core/lib/src/graph/engine/controller.rs` and `controller/` without
  reconciliation (about 9,500 lines without tests).
- `drasi-core/lib/src/graph/engine/controller/reconcile.rs` and `reconcile/`
  (about 4,800 lines); `validate_definition` at `reconcile/validate.rs:19`.
- `drasi-core/lib/src/management/runtime.rs` and `runtime/` (about 3,600 lines).
- `drasi-core/components/host-sdk/src/plugins/processing.rs` and
  `processing/` (about 4,500 lines).
- `drasi-core/lib/src/graph/engine/topology.rs:613-617`:
  `validate_structure`.

**Done when:** Each changed area has a clear single owner and there is one
authoritative graph state. [API/structural conformance](#cw-10),
[combined failures](#cw-39) and [matched measurements](#cw-40) pass before and
after each refactor. Fewer files or lines alone is not completion.

<a id="cw-24"></a>

### Finish logging control for plugins and profiling (CW-24)

**Kind:** Operational capability. **Area:** Core observability, plugin SDK/Host.
**Priority:** Medium. **Effort:** Small to medium.

**Cleanup pass (done):** Wave G (the `diag!` macro and the profiling interfaces) and Wave K (component tags on plugin records).

Applications can compose Drasi's component logging into their own subscriber
(`ComponentLogRuntime`, `logging.layer()`,
`DrasiLib::builder().with_component_logging(...)`; `drasi-core/lib/README.md:803-823`),
and every loaded plugin forwards its `log` records to the host through
the logging bridge (`install_host_logger`,
`drasi-core/components/plugin-sdk/src/diagnostics.rs:116`, installed
at `.../plugin-sdk/src/lib.rs:348`). Records made inside a
component's telemetry scope are tagged with that component
(`drasi-core/lib/src/observability/plugin_telemetry.rs:225-250`).

**What remains:**

- Records a plugin makes outside a component scope reach the host logger
  without a component tag. **Unverified:** whether background tasks that
  plugins spawn keep the scope. Check the shipped plugins and either propagate
  the scope or document how plugin authors should.

Done in the cleanup pass: the profiling interfaces are settled
(`ProfilingMetadata` stays; the unused configuration family is deleted,
`ae1c7696`); `diag!` is gone and plugins log through `log` (`469ac328`);
component workers keep their component scope (`cd9e6bbb`).

**Example:** a source spawns a reconnect task with `tokio::spawn` and
no scope; its "connection refused" warning reaches the host log but not
`/sources/<id>/logs`.

**Done when:** every plugin record that belongs to a component is tagged with
it, the profiling interfaces are settled, and the docs describe the bridge.
Server's component-log test is
[SW-32](../../../drasi-server/docs/remaining-work.md#sw-32).

<a id="cw-25"></a>

### Finish tracing through reactions and destinations (CW-25)

**Kind:** Operational capability. **Area:** Core, reactions, destinations.
**Priority:** Medium. **Effort:** Medium.

W3C trace context is carried from source ingress through inputs, outputs,
pipes, batches and admission; batches and joins use span links with limits;
and the HTTP and gRPC sources accept an incoming `traceparent`
(`drasi-core/lib/README.md:1095-1107,1195-1200`). Replay after a restart starts
fresh context instead of inventing durations
(`drasi-core/lib/README.md:1268-1278`).

**What remains:**

- The HTTP and gRPC reactions do not send `traceparent` to destinations, so
  a trace stops at the reaction; no `traceparent` appears in
  `drasi-core/components/reactions/*/src/`.
- Record one span per delivery attempt, so a retry is visible.
  **Unverified:** whether existing reaction spans already distinguish attempts.
- Keep trace context separate from the identity used to deduplicate or
  recover business work, such as the `x-drasi-delivery-id` idempotency key.

**Example:** a POST to the HTTP source updates a row, a query joins it,
and an HTTP reaction delivers the result after one retry. The trace should show
both delivery attempts and continue in the destination service.

**Done when:** a selected request can be followed through each delivery
attempt into the destination, with no invented duration across a restart.
Persistent reconstruction has no historical context by design.

<a id="cw-26"></a>

### Fill the remaining measurement gaps (CW-26)

**Related review findings:** [CR-L02](#cr-l02), log-loss metric integration;
[CR-K08](#cr-k08), adaptive backlog estimates. These do not invalidate existing
plugin spans or queue counters.

**Kind:** Operational capability. **Area:** Core, plugins, Server.
**Priority:** Medium. **Effort:** Medium.

Core records metrics for every component kind: `drasi.component.*`
(availability, calls, inputs, outputs, operation duration), queue pressure
(`drasi.queue.depth`, `depth_max`, `blocked_enqueues`, `drops`,
`edge_info`), `drasi.source.events_dispatched`, `drasi.errors`,
`drasi.pipeline.end_to_end.duration`, `drasi.query.*` and the reaction
checkpoint, dedup, gap and recovery counters. Server exports them over OTLP.

**What remains:**

- Earliest-subscriber or per-subscriber QoS lag. Queue depth and blocked
  enqueues show pressure but not which subscriber holds it back.
- Connector-specific plugin metrics. The SDK facility exists
  (`ConstructionContext::plugin_metrics`,
  `drasi-core/lib/src/graph/engine/specification.rs:1157`), but no
  connector plugin uses it yet; see [Source X-07](#source-x-07).
- Conformance assertions that each metric reports exactly the expected counts
  and timing boundaries across normal work, retries, batching and failure.
  These live with [public observation conformance](#cw-10) and
  [completion evidence](#cw-36).
- **Unverified:** why `drasi.reaction.results_processed` stays at zero in
  Server's walkthrough
  ([SW-36](../../../drasi-server/docs/remaining-work.md#sw-36)).

**Example:** a QoS channel whose slowest required subscriber is a slow HTTP
reaction blocks admission at the source. `drasi.queue.blocked_enqueues` rises, but
no metric names the lagging subscriber.

**Done when:** subscriber lag and connector metrics exist, and the
conformance assertions pass.

<a id="cw-69"></a>

### Curate the public API before a stable release (CW-69)

**Related review findings:** [CR-C01](#cr-c01), aggregation interface narrowing (resolved);
[CR-C08](#cr-c08) and [CR-C09](#cr-c09), shared value representation questions.

**Kind:** API improvement. **Area:** Core, shared contracts and SDK consumers.
**Priority:** High before advertising a stable API. **Effort:** Large.

**Cleanup pass (done):** Wave J. The written compatibility policy stays with [CW-73](#cw-73).

Much of `drasi-lib`'s public surface is exposed by accident through wildcard
re-exports, and several inspection and status values have unclear or
inconsistent meanings. Once a stable release is advertised, every exported item
becomes a compatibility promise, so the surface has to be chosen deliberately
first.

**What remains:**

- Replace wildcard re-exports with intentional exports and document what the
  `graph` namespace promises.
- Review public constructors, builders, `#[non_exhaustive]` use and exposure of
  third-party collection types; choose extensibility per type rather than
  hiding every field.
- Group the `DrasiLib` facade by responsibility while keeping one runtime owner.
- Return structured values instead of `Debug` strings from inspection, use
  explicit component kinds instead of catch-all role fallbacks, and document the
  casing/translation between public and factory settings.
- Done: `ManagementStatus`'s field is `topology_converged`, documented apart
  from `converged()`; `with_management` is gone and the management setters
  fill one options value; `BroadcastPipe` documents its single-receiver,
  drop-oldest contract.
- Preserve typed error classification and causes.
- Decide the platform-crate items that nothing in the repository uses but the
  guides or READMEs advertise (for example `drasi_lib::workers`,
  `RocksDbIndexProvider`/`GarnetIndexProvider`): keep them as API, or delete
  them and fix the guides. The cleanup pass's Wave G kept them; the list is
  in its report.
- Index storage has four names for one concept: `IndexBackendPlugin` and
  `IndexProvider` in `drasi-core`, and `RocksDbIndexProvider` beside
  `RocksDbGraphIndexProvider` in the RocksDB crate. Waves I-1 and J kept
  them for Drasi Server; pick one name per role.
- Test-only public items. About 180 public items are used only by tests
  (review 3, Wave P2, which narrowed or deleted the rest). Owner decision:
  they stay public for now. Move the cross-crate ones behind `test-support`
  features: `drasi-core`'s `test-support` feature already gates the
  future-queue consumer (`set_future_consumer`, `AutoFutureQueueConsumer`);
  extend it to the `QueryExecution::process_*` hooks and
  `QueryBuilder::with_session_control` (also used by `query-perf`), and widen
  DrasiLib's for the engine internals `lib/tests` uses. The Host SDK's
  `create_component_with_services` and
  `create_component_with_processing` stay public, because about 40 test
  programs built without `test-support` use them.
- Type-name suffixes (Wave I-2, R2S-17, not done): one rule for `*Config`,
  `*Options` and `*Settings`, and rename the `*Runtime` information records
  (`SourceRuntime`, `QueryRuntime`, `ReactionRuntime` in
  `lib/src/config/runtime.rs`) to `*Info`.

**Example:**

- Runtime inspection reports some errors as `format!("{error:?}")`, so
  changing a Rust error type changes the public text.

**Evidence:**

- `drasi-core/lib/src/observability.rs:58`,
  `drasi-core/lib/src/observability/telemetry.rs:7-8`: wildcard re-exports.
- `drasi-core/lib/src/graph/runtime/inspection.rs:62,76`: `Debug`-formatted
  errors.

**Done when:** Representative downstream clients build against the curated
surface; the compatibility policy is written down and distinguishes Rust API,
plugin ABI, wire and persisted-format promises; numeric revision/fencing values
are not presented as authorization capabilities. Downstream compilation,
API/semver and publication checks are [CW-85](#cw-85); behavioral API
conformance is [CW-10](#cw-10).

<a id="cw-71"></a>

### Add optional configuration-store housekeeping integrations (CW-71)

**Kind:** Optional operational improvement. **Area:** Core management, providers, Server.
**Priority:** Medium for long-lived managed deployments. **Effort:** Large.

The persistent (redb) managed-configuration store keeps named configuration
snapshots until they are deleted by hand, and its encryption key must be
passed in as raw bytes. Long-lived deployments need age-based snapshot cleanup
and integration with a real key provider.

**What remains:**

- Add opt-in snapshot retention by age that uses the existing revision-checked
  delete, so it cannot remove a snapshot that changed concurrently.
- Integrate an application key provider (for example a secret store or KMS)
  with the existing atomic key rotation, so a missing or rotated key leaves the
  store recoverable across cancellation and restart.
- Document backup handling and key recovery. State plainly that rotation does
  not securely erase or re-encrypt existing backups, and that restoring a
  configuration snapshot does not rewind query data or receipt batches.

Already present, and not to be replaced by a second store: opt-in receipt
expiry (`receipt_batch_capacity`), revision-checked snapshot deletion and
`rotate_key`.

**Example:** An operator wants "delete configuration snapshots older than 30
days" and wants the store key fetched from Azure Key Vault at startup and
rotated there. Today both need custom application code around
`delete_configuration_snapshot` and `rotate_key(key: [u8; 32])`.

**Evidence:**

- `drasi-core/components/config_stores/redb/src/configuration/housekeeping.rs:10-16`
  (`ConfigurationStoreOptions`), `:374` (`rotate_key`).
- `drasi-core/components/config_stores/redb/src/configuration.rs:132`: the store
  takes a raw 32-byte key.
- `drasi-core/lib/src/management.rs:687-761`: snapshot list/delete/restore API.

**Done when:** Retention cannot delete a concurrently changed snapshot; expired
requests cannot be reapplied as new work; unavailable or rotated keys preserve
recoverable ownership across cancellation and restart. Persistent namespace,
operator-recovery and race tests are in [CW-07](#cw-07) and [CW-39](#cw-39).

<a id="cw-72"></a>

### Make component capabilities and wrapper delegation explicit (CW-72)

**Related review finding:** [CR-C02](#cr-c02) retains the middleware factory
dependency question. Existing element-index injection and negotiated
services do not establish that the broader factory proposal is needed or done.

**Kind:** API/design improvement. **Area:** Core component contracts, wrappers, SDK/Host.
**Priority:** Medium. **Effort:** Large.

`Component` and its sub-traits have many optional hooks with
default implementations. A wrapper component (such as a checkpointing or proxy
wrapper) that forgets to forward one silently uses the default, so the wrapped
component appears to lack a capability, or a no-op default looks like success.

**What remains:**

- Document which hooks are required, optional or unsupported for each role,
  and the `Send`/`Sync`, serialization and cancellation obligations of the
  asynchronous hooks.
- Replace hand-written forwarding with a capability or delegation design that
  makes a missing forward a compile error or an explicit "unsupported" result.
- Any ABI extension must be explicitly versioned and negotiated, never inferred
  from a trait name or a successful no-op default.
- Add further services only for a concrete need. Factories can
  receive only the Host's fixed resource set (bootstrap, QoS channel,
  checkpoint, identity, processing); reuse scoped services rather than pass Rust
  objects or storage pointers across FFI. In-place updates
  (`assess`/`apply`), query processing/bootstrap/scheduling/output services and
  non-query scheduling are already negotiated; do not reopen them.

**Evidence:**

- `drasi-core/lib/src/graph/component/contract.rs`: traits with defaulted
  hooks.
- `drasi-core/components/host-sdk/src/plugins/factory/component_factory.rs:178-193`:
  the fixed resource set.
- `drasi-core/components/plugin-abi/src/lib.rs:245-250,324`:
  plugin `assess`/`apply`.

**Done when:** Wrapped and unwrapped components provide the same advertised
behavior, shown by the capability/delegation matrix in [CW-10](#cw-10), and
unsupported combinations reject before promising successful cleanup.

<a id="cw-73"></a>

### Finish release documentation (CW-73)

**Kind:** Release preparation/documentation. **Area:** Core, Server and consumers.
**Priority:** High before the first release. **Effort:** Medium.

The published install instructions must match what is actually released.
There are no users to migrate (decided: no backward compatibility,
migrations or version increments), so the release notes say that this is a
new release whose stored state, configuration and plugins are not read by
or from earlier versions, and no migration guide is written (changed 13
December 2026).

**What remains:**

- Carry the required query-factory registration, supported storage profiles,
  per-item transport limits ([CW-76](#cw-76)), retained recovery rules and
  reset-baseline behavior into the published package and Server instructions.
- Verify distribution metadata and that matching plugin libraries are
  available, instead of assuming a local build is an installable plugin.
- Once matching packages are published, update navigation and install snippets
  to that release. Until then keep the truthful source-build instructions
  (component READMEs currently use `drasi-lib = { path = "../drasi-core/lib" }`).
- Fix the two links to files that do not exist: `drasi-core/docs/README.md:9`
  (`../CONTRIBUTING.md`) and
  `drasi-core/docs/contributing/contributing-code/contributing-code-reviewing/README.md:144`
  (`../../../CODE_OF_CONDUCT.md`).
- Give each contract topic in the usage, configuration and reference documents
  one authoritative home and link to it, instead of repeating explanations.
- Generate versions and changelogs with release-plz (`drasi-core/release-plz.toml`),
  never by hand.

**Example:** A new user must be able to install the released Server and
query plugin, or add `drasi-lib` to a program, and run the getting-started
example without reading source code.

**Evidence:** `drasi-core/docs/README.md:9`;
`drasi-core/components/continuous-models/query/README.md:60-100`
(current registration instructions); `drasi-core/lib/Cargo.toml:18`
(`version = "0.9.3"`).

**Done when:** A reader can build or install the advertised version and
choose the right configuration using only the published guidance. Link, docs.rs/package, documented-command (including the
`build-test-plugins` Make target) and developer-guide example checks
are [CW-85](#cw-85).

<a id="cw-74"></a>

### Evaluate optional pipe throughput policies (CW-74)

**Kind:** Optional performance capability. **Area:** Core pipes and delivery.
**Priority:** Low (nice-to-have; measurement-led future work). **Effort:** Medium to large.

Pipes currently limit how much data is queued (capacity) but not how fast it
flows, and a subscriber handles deliveries in order. Some workloads may benefit
from rate limits or from letting several deliveries complete independently.
Only adopt either if measurements show a need.

**What remains:**

- Evaluate asynchronous rate/burst limits on admission or delivery, kept
  separate from capacity quotas.
- If measured workloads need independently completing in-flight deliveries,
  design a bounded acknowledgement window that advances durable progress only
  through the contiguous completed prefix.
- Leave the existing `receive_batch` contract unchanged.

**Example:** An HTTP reaction with a destination limit of 100 requests per second
could use a rate/burst policy instead of failing and retrying. A reaction with
independent 200 ms calls could keep 8 in flight; if deliveries 1, 2 and 4
complete, progress advances only to 2.

**Evidence:** `drasi-core/lib/src/graph/pipe.rs:326`,
`graph/pipe/qos/endpoint.rs:266`, `graph/pipe/retained.rs:405` (`receive_batch`); no rate or
in-flight window in the pipe implementations.

**Done when:** Each adopted policy enforces its rate/burst or window bound
without changing ordering, shared QoS accounting or required delivery
guarantees. Controlled-clock/failure tests are [CW-39](#cw-39) and measurements
are [CW-40](#cw-40). Reject complexity that measurements do not justify.

<a id="cw-75"></a>

### Extend isolated-host platform and containment capabilities (CW-75)

**Kind:** Optional platform capability. **Area:** instance-host, bridge, Server.
**Priority:** Required before advertising an additional profile. **Effort:** Large.

The instance host, which runs DrasiLib instances as supervised child
processes, works only on Unix and provides no OS-level resource containment.
Its runtime budgets are scheduling and size limits, not a sandbox.

**What remains:**

- If Windows hosting is required, define and implement a Windows
  supervision profile. On non-Unix platforms the supervisor factory is
  registered but rejects use.
- Where a deployment needs it, add explicit kernel CPU/memory/process
  containment (for example cgroups or job objects) and kernel-enforced
  parent-death fencing. In-process unwind handling cannot contain aborts or
  unsafe memory faults.

**Example:** A host manifest with
`runtime.requireHardResourceIsolation` set to `true` fails validation with "hard
CPU/memory/security isolation is unsupported; runtime budgets are not an OS
sandbox".

**Evidence:**

- `drasi-core/components/instance-host/src/lib.rs:7-34`: modules are
  `#[cfg(unix)]`; `unsupported.rs` is used elsewhere.
- `drasi-core/components/instance-host/src/config.rs:44-59,131-138`:
  `RuntimeBudget` and the rejected isolation options.

**Done when:** Each adopted hosting/containment profile implements its
ownership and isolation contract and passes [CW-91](#cw-91)'s
platform/network qualification. This adds no remote component-method executor,
distributed transaction promise or automatic remote provisioning.

<a id="cw-76"></a>

### Transfer oversized query records and envelopes (CW-76)

**Kind:** Transport capability gap. **Area:** Contracts, ABI, SDK/Host.
**Priority:** High before claiming parity for large individual payloads.
**Effort:** Medium.

A query can process an item up to 64 MiB, but cannot return any single
result record or envelope larger than 16 MiB when results are read back.
Whole result sets are already paged without a total size limit; the problem
is only one oversized item.

**What remains:**

- Add negotiated, bounded fragmentation and reassembly for individual items,
  reusing the existing codecs and owned transfers.
- Apply it consistently to snapshot, replay, recovery-view and follow reads.
- Preserve schema/identity checks, coherent snapshot/history heads, page order,
  cancellation and activation retirement.
- Do not just raise all limits or keep an unbounded second copy.

**Example:** A query emits a row containing a 20 MiB JSON document. Processing
succeeds, but a snapshot read or replay of that row fails because the encoded
read reply exceeds `MAX_READ_BYTES`.

**Evidence:**

- `drasi-core/components/plugin-abi/src/output_reads.rs:19`:
  `MAX_READ_BYTES = 16 MiB`.
- `drasi-core/components/plugin-abi/src/lib.rs:34`:
  `MAX_MESSAGE_BYTES = 64 MiB`.
- `drasi-core/components/host-sdk/src/plugins/output/reads.rs:242`,
  `output/reads/transfer.rs:291`, `output/follow.rs:257`: oversize rejection.

**Done when:** An item valid for processing but larger than 16 MiB can be read
and replayed intact, with a stated end-to-end maximum and allocation bound.
Boundary-size, malformed-fragment and cleanup tests are [CW-41](#cw-41).
Aggregate queue/result memory quotas are [CW-29](#cw-29).

<a id="cw-108"></a>

### Return query result elements as element JSON (CW-108)

**Kind:** Issue. **Area:** Core (contracts), Server.
**Priority:** High for any query that returns a whole node or relation.
**Effort:** Small; the fix is committed, verification remains.

When a query result is projected to JSON (result envelopes, the
`QueryResult` handed to reactions and Server's results endpoint, graph views),
values without an explicit arm fall through to a catch-all that writes Rust
`Debug` text. A query such as `MATCH (n:Person) RETURN n` therefore returns
`"n": "Element(Node { ... })"` as a string instead of the node's properties.
`ElementMetadata`, `ElementReference`, `ListRange`, `Expression` and `Awaiting`
take the same path.

**Fix (committed in `361d34c3`, not yet run through the workspace gates):**
`query_value_to_json` now has explicit arms: `Element` uses the existing element
JSON conversion (properties plus `$metadata`), `ElementMetadata`,
`ElementReference` and `ListRange` use their `Display` text, and `Expression`
and `Awaiting` stay as explicit text, so no variant reaches a catch-all. The
test `returned_elements_project_to_element_json_not_debug_text` covers node,
metadata and reference projection.

**Evidence:** `drasi-core/components/contracts/src/internal/typed_change/adapters.rs:704-758`
(`query_variables_to_json`, `query_value_to_json` with the `_ =>
format!("{value:?}")` catch-all before the fix); callers in `query_codec.rs:670,715` and
`graph_view.rs:698`.

**Done when:** the workspace gates pass with the fix and its test, and a Server
query returning a node shows the node's properties in its results.

<a id="cw-109"></a>

### Resume a persistent query bootstrapped over a query edge without gaps (CW-109)

**Kind:** Qualification. **Area:** Core and query plugin.
**Priority:** High before claiming crash recovery for query chains (a gap
here loses or repeats changes). **Effort:** Medium; shares its tests with
[CW-111](#cw-111).

**Runtime contract:** A persistent downstream query commits its upstream output
identity with the snapshot watermark and completion marker. On restart its
data connection requests `replay_after` using that identity and its **last
committed logical input sequence**, not the snapshot cut or the last enqueue.
Retained envelopes go through normal processing before buffered live input;
receiving the replay head does not advance the checkpoint.

A retention gap or a different producer epoch reaches startup as a typed `Gap`
or `EpochChanged`. Strict fails without rescanning; `AutoReset` uses the
existing guarded reset policy. A paired source instead restores its connector
handover from opaque session state. That state is not an output cursor.

**Regression coverage:** [Session implementation](../src/graph/bootstrap/session.rs)
and [loaded query-chain tests](../../components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain.rs).
The `indexed_edge_restart_*` cases use the plain data connection without
an application-supplied downstream provider. These subscriber-restart cases
are distinct from both the output-resource tests and the process-kill matrix.

**Done when:** a process-kill test of a durable query-to-query chain over edges
through the query plugin shows no loss or duplicate after restart, and an uncoverable gap produces a typed startup reset (or
`IncompleteBootstrap` under strict recovery) that `AutoReset` can repair,
instead of silent continuation or a processing failure. Covered by the chain
matrix in [CW-111](#cw-111).

<a id="cw-110"></a>

### Bootstrap chains through continuous models and into reactions (CW-110)

**Kind:** Unsupported capability. **Area:** Core, Host SDK, continuous model plugins.
**Priority:** Medium. **Effort:** Medium to large.

Initial data reaches a component only when it has a compatible bootstrap input
connected to a compatible bootstrap output. Several realistic chains have no
such path today (survey of 2026-11-20 at `4385703a`, rechecked against the
current tree for the middleware facts):

- `source → stateless continuous model → query`: the query cannot bootstrap from the
  source edge because it does not read the source's data directly, and a
  stateless continuous model may expose no bootstrap output.
- `query → middleware`: refused at binding, because the middleware accepts only
  a quiescent bootstrap (`quiescent_bootstrap`, optional) while a query's
  output snapshot completes durably.
- `query → view`: supported. The view initializes from an upstream query
  through the edge or a bound output bootstrap provider, and its output is
  persistent with a persistent processing provider
  (`components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain.rs`,
  `stateful_in_the_middle`).
- Arithmetic has no bootstrap ports; reactions have none, so a reaction never
  receives initial rows as changes, only through snapshot reads.
- `query → geometry`: supported in the same way as the view, through the
  same chain test; geometry also bootstraps from a SQLite provider
  (`components/host-sdk/tests/query_plugin/bootstrap/provider/middleware.rs`).
- The Continuous Optimizer and Continuous Policy were not part of the survey; their
  bootstrap ports need the same review.

**What remains:** decide per combination whether it should be supported
(for example a quiescent re-serve of a durable snapshot for middleware, or a
continuous model relay that forwards a bootstrap through itself) or is inherently
unsupported, declare that in the component descriptions, and document the
refusals in the continuous model guide. Do not infer support from configuration.

**Evidence:** **Unverified** after the cleanup pass:
`drasi-core/components/continuous-models/middleware/src/` (quiescent, optional
bootstrap input);
`drasi-core/components/host-sdk/src/plugins/factory/requests.rs:409-449`
(Host-added bootstrap ports for plugins).

**Done when:** each listed chain either bootstraps end to end in a test or is
refused at binding with a documented reason.

<a id="cw-168"></a>

### Make the developer guide definitive and give drasi-core a technical reference (CW-168)

**Kind:** Documentation plan (decided 13 December 2026 by the owner).
**Area:** drasi-core documentation. **Priority:** High. **Effort:** Large.

**Decision.** Documentation has three homes, each with one job:

1. **The developer guide** (`lib/docs/developer-guide/`) is the definitive book
   for drasi-lib. It teaches building, composing, operating and recovering
   applications, *using* the plugins that connect a graph to external systems,
   and *writing* plugins of every type, through testing, packaging, signing and
   publishing. Plugin authors read this book; there is no separate plugin guide.
   Its scope is stated at the top of its `AGENTS.md`.
2. **The technical reference** (`docs/reference/` at the repository root) is
   for looking things up: the graph definition format, settings, data schemas
   and the data model, capabilities and compatibility, the plugin catalogue and
   each kind's configuration, built-in components, errors and refusals,
   telemetry names, the ABI and wire format, and entry points into rustdoc.
3. **The maintainers guide** (`lib/docs/computation-graph-maintainers-guide.md`)
   explains the internals.

The per-type standards beside the plugin code are the checklists a plugin must
meet, renamed `components/<type>/STANDARD.md`; the guide's plugin chapters end
by linking them.

**Why.** The guide's own charter says it teaches all of drasi-lib, plugins
included, and that a guide and a reference are different texts. It had drifted
on both: Stockroom wrote no plugin (its `plugins` feature was empty), no lesson
used the common integrations, plugin authoring was spread over the SDK README
and four checklists, and reference material (settings, large tables) was
moving into the book. The format reference lived only in the coordinator's
specification, outside any repository users see.

**What remains.**

- **Guide, using plugins:** a Part II chapter, "Connect external systems", in
  which Stockroom reads from a PostgreSQL source and notifies through an HTTP
  reaction, configured in a definition.
- **Guide, Part V "Extend drasi-lib with plugins":** one chapter each for a
  source; a reaction (including delivery-tracked and transactional
  reactions); a continuous model (state, fingerprints, update planning); a
  bootstrap provider; services and the secret-store, identity and
  index/state-store providers; and one for testing with the conformance kit,
  packaging, signing and publishing. Stockroom writes and loads a working
  plugin of each type. The authoring half of Chapter 18 moves into Part V;
  Part IV keeps loading and process isolation.
- **Guide, reference material out:** Appendix D and reference-style tables
  move to the reference; the book links to them.
- **Reference:** the graph definition reference (every section and field, its
  default and its refusals, with the JSON schema); the settings reference;
  capabilities and compatibility; the plugin and kind catalogue
  (`STANDARD-COMPONENTS.md` and each kind's configuration in one shape for
  every plugin type, including bootstrap providers, continuous models and
  providers); built-in components (application components, middleware,
  transactions, time merge); runtime concepts (schemas, ports and pipes,
  `qos`, the data model); errors and refusals; telemetry; the plugin interface
  (ABI and wire format, host services, SDK traits by role); rustdoc entry
  points. `lib/README.md` shrinks to an overview and a quick start.
- **Standards:** rename the four `*-GUIDE.md` standards to `STANDARD.md`.
- **Later:** how-to guides and an operations guide (deployment, sizing,
  backup and restore of stores, security hardening, troubleshooting).
- **Telemetry declared but never recorded:** `drasi.reaction.dedup_skips`,
  `drasi.reaction.gaps_detected` and `drasi.reaction.recovery_triggers` are in
  the telemetry catalogue (`docs/reference/telemetry.md`) but nothing records
  them. Record them where the events happen, or remove them from the
  catalogue.
- **Log and message defects found while writing the guide:** the stall log
  line repeats its prefix ("permanent delivery failure: permanent delivery
  failure: …"), the same defect [CW-156](#cw-156) records for "invalid graph
  definition"; and a warning the Stockroom feed plugin logs (Chapter 20,
  `lib/docs/developer-guide/stockroom/src/extensions/`) does not appear in the
  host's output — check that plugin log records reach the host's log
  subscriber.
- **Starter plugins and the conformance kit:** Stockroom's feed (Chapter 20) and
  reorder-priority model (Chapter 22) do not refuse a second start, which the
  conformance kit flags; fix them and add them to Chapter 25's suite.
- **Optimizer namespace:** `drasi.standard/optimization` declares no record
  namespace, so a definition cannot take a namespace from its output
  (`components/continuous-models/optimizer/CONFIGURATION.md`).
- **Guide lesson still missing** (the reader review of the guide; the other
  missing lessons were added):
  - *Durable and paired bootstrap providers* (Chapter 23): the warehouse feed
    keeps no positions, so no Stockroom provider implements
    `DurableBootstrapProvider` or `SourceBootstrapCoordination`, and catch-up is
    taught in prose. A lesson needs a source with real positions to pair with.

**Done when:** the guide's Part II integration chapter and Part V exist with
working, checked code (`check_book.py --test`); the reference covers every
item above and the guide links to it; no reference catalogue remains in the
book; `lib/README.md` is an overview; every link resolves.

<a id="cw-170"></a>

### Deliver an unfinished delivery-tracked operation once after a restart (CW-170)

**Kind:** Investigation, then issue. **Area:** Host SDK (delivery reactions),
core graph (query output replay). **Priority:** High: a delivery-tracked
reaction is exactly-once. **Effort:** Medium.

Found while writing the developer guide's delivery-tracked reaction
(Chapter 21's Alternative, `lib/docs/developer-guide/stockroom/tracked.yaml`,
`stockroom/tracked-notifier`, a RocksDB store bound to its `delivery` slot):

- With a bounded pipe from the persistent query, an output the reaction had
  not completed when Stockroom stopped was **not delivered** after a restart.
- With a `qos` pipe on the reaction's input, it was delivered after the
  restart with the same delivery ID, but the order file held the line
  **twice with the same ID** — once even without a restart — while the
  reaction printed it once.

**Evidence:** `components/host-sdk/src/plugins/proxy/delivery_reaction.rs`;
query output replay to a bounded subscriber; the guide stream's report.

**What remains:** reproduce both in a focused test (a delivery reaction
behind a persistent query, stopped with an operation in flight; with a
bounded pipe and with a `qos` pipe); find whether the bounded subscriber is
not replayed from its committed position, and why the external write
happens twice; fix, and add the guide's Try it once it holds.

**Done when:** in both pipe forms an unfinished operation is delivered
exactly once after a restart, and never twice without one, with tests.

<a id="cw-171"></a>

### Refuse a definition whose store's `declare` refuses its configuration (CW-171)

**Kind:** Issue. **Area:** Core (`lib` definition compilation).
**Priority:** Medium. **Effort:** Small.

Found while writing the developer guide's index provider lesson (Chapter 24,
`lib/docs/developer-guide/stockroom/src/ledger.rs`,
`stockroom/ledger-indexes`). `IndexProviderFactory::declare` documents that
DrasiLib asks it when a configuration is checked
(`components/plugin-sdk/src/providers.rs:276-283`), and
`ProviderDescriptor::claims` returns "the declaration's refusal"
(`lib/src/definition/registry.rs:70-97`). Both callers drop the refusal:
`lib/src/definition/compatibility.rs:470-476` turns it into no claims with
`.ok()`, and `lib/src/definition/compile/providers.rs:331-333` treats the
store as volatile with `.map_or(true, ...)`. The definition is accepted, and
the store fails later, when a component opens it.

**Reproduction:** in the starter's `current.yaml`, set the store's kind to
`stockroom/ledger-indexes` and its `path` to `""`, then run
`cargo run --locked --features plugins,persistence -- definition current.yaml`.
The factory's `declare` refuses `path` (`path must not be empty`), but the
definition is accepted and Stockroom stops with
`component 'low-stock' failed: No such file or directory (os error 2)`.

**Done when:** a refusal from a store's `declare` refuses the definition at
`storage.<name>.config.<setting>`, with a test; the guide's Chapter 24 then
shows the refusal.

<a id="cw-172"></a>

### Bring across `main`'s changes this branch lacks (CW-172)

**Kind:** Integration. **Area:** Core, Server, test-infra,
learning-drasi-server. **Priority:** High before this branch replaces `main`;
Medium until then. **Effort:** Medium.

On 13 December 2026 `main` had 24 commits that this branch lacks: drasi-core 15
since the merge base `207ef6f3c`, Drasi Server 4, test-infra 4 and
learning-drasi-server 1 (docs none). Merging this branch into `main` as it is
reverts every one not yet carried across.

**Carried across:**

| `main` | Change | On this branch |
|---|---|---|
| #1000 `a0d1343dd` | RocksDB upgrade for Ubuntu 26.04 toolchains | `b07056615` |
| #1003 `f9dc1cf97` | `previousValue` and `previousDistinctValue` keep every value type | `393e58943`, `4a2fd634b` |
| #1024 `5ec0ed68c` | Negative and reversed list slice bounds | `2c70cbe74` |
| #987, #991, #996, #997 | Release and registry ABI checks, bootstrap recovery, runtime release at shutdown | Their test intents, met by this branch's own code (`5e5bef3d3`); the rest of #987 is below |
| #1013 `127d7b96e` | The ABI marker reader is inline, so a MinGW plugin DLL carries one marker | `4f17bf1e2`, with `components/plugin-abi/tests/abi_reader_codegen.rs` |
| #1007 `6beda7e49` | The release build containers install a pinned `protoc` | `e86e39985` ([CW-67](#cw-67)) |
| Server #225, test-infra #102 and #105 | Version bumps change only `drasi-server`; the Azure workflow's VM size and network cleanup | [SW-64](../../../drasi-server/docs/remaining-work.md#sw-64) |

**Still to bring across in drasi-core:**

- **Release hardening (#987, `1f59acf7e`).** `main` publishes from one
  prepared, hashed candidate (`.github/scripts/release-candidate.py` and its
  tests, with `nightly.yml`, `publish-plugins.yml`, `publish-crate.yml` and
  `release-plz.yml`), builds plugins with `--locked`, embeds the candidate's
  source commit in plugin metadata (`DRASI_BUILD_GIT_SHA`, passed through
  `Cross.toml` and the manylinux build) and keeps the reviewed dependency
  baseline (`release-plz.toml`: `dependencies_update = false`). This branch has
  none of it: there is no `release-candidate.py`, and `release-plz.toml:24` sets
  `dependencies_update = true`. Port it onto this branch's workflows and xtask
  before releasing from this branch; it touches the same files as
  [CW-85](#cw-85) and the [publishing](#phase-2-publishing) decisions.
- **Architecture checks with cargo-bylaw (#1001, `9469f3e01`). Decision.**
  `main` checks crate dependency rules with `bylaw.toml` and
  `.github/workflows/architecture.yml`. Its rules name `main`'s crates and
  layout, so adopting it here means writing them again for this branch (which
  checks its plugin rule with `ci/check_plugin_dependencies.py`); the
  alternative is to leave it out.
- **Three plugins (#993, #992, #994). User decision:** see [CW-44](#cw-44).
- **Handlebars templates on musl (Server #227). Latent.** `main`'s Server
  documents that Pest 2.9.3 refuses to parse a template when less than 64 KiB
  of stack is left, and that on musl the main thread can report less than
  that at startup; `main` validates templates on a temporary larger stack
  (`stacker::maybe_grow`). On this branch the Server parses no templates: the
  reactions compile them through `template-common`
  (`components/reactions/{http,sse,grpc}/src/render.rs`), and `Cargo.lock`
  holds Pest 2.9.1, so nothing fails yet. Before Pest 2.9.3 or later enters
  the lock, compile templates with enough stack and add a low-stack test like
  `main`'s `test_hello_world_templates_pass_with_low_stack`.

**Still to bring across elsewhere:** the Server's nightly release rehearsal
(#230) and Trading setup before connecting (#219), and test-infra's nightly
E2E run (#93) and stock-market workflows with their harness fixes (#101), in
[SW-64](../../../drasi-server/docs/remaining-work.md#sw-64).

**Not applicable:** #990 (`1ed505dc3`) isolates `main`'s plugin SDK 0.12
compatibility release, which this branch's plugin ABI 0.1.0 replaces; #969
(`f40c2c517`) is a release-plz release commit, and versions and changelogs are
generated; learning-drasi-server #36 (`b0ef657`) fixes the OpenTelemetry
tutorial for released plugins, and this branch's tutorial was rewritten for
the plugin model (`ecc0f30`).

**Done when:** each item above is on this branch or has a recorded decision to
leave it out, and `git log $(git merge-base HEAD origin/main)..origin/main`
finds nothing else in any of the five repositories.

<a id="cw-165"></a>

### Rebuild a component when a secret it uses changes (CW-165)

**Kind:** Improvement (proposed, optional). **Area:** Core (`lib` update
planning and fingerprints). **Priority:** Low. **Effort:** Small to medium.

Updates are planned from fingerprints of a component's configuration (spec
7.3). A secret reference is fingerprinted as the reference, not its value,
so a changed secret behind the same reference is invisible: the component
keeps running with the old credential until something else rebuilds it.
Specification point 9.4 proposed (10 December 2026, as optional) that
DrasiLib add a keyed hash of each resolved secret to the runtime fingerprint
at creation, so that a changed secret at least rebuilds the component.

**Evidence:** `fingerprint_change` and `change_class`
(`lib/src/management/runtime/update_planning.rs:106`,
`lib/src/graph/engine/update_plan.rs`); the coordinator's
`docs/graph-definition/unified-design.md` §9.4 (last row).

**What remains:** decide whether to do it (a user-visible behaviour: a secret
rotation restarts the components that use it); if yes, hash each resolved
secret with an instance-local key (never store or log the value), add it to
the runtime fingerprint at creation and compare at start.

**Done when:** rotating a secret behind an unchanged reference rebuilds the
components that use it at the next start, without the secret value appearing
in the stored record, with a test; or the decision not to is recorded.

<a id="cw-166"></a>

### Extensible capabilities and an operator policy hook (CW-166)

**Kind:** Improvement (design). **Area:** Contracts, plugin ABI, Host SDK.
**Priority:** Low. **Effort:** Large.
**Status:** USER-DEFERRED (compatibility design §7.7, 10 December 2026).

The compatibility matcher works over a closed default capability set and a
closed host-fact enum. Two extensions were deferred:

- **Extensible capabilities:** plugin- or host-defined capabilities beyond
  the default set (for example process- or container-based isolation, or
  access to environment variables). It needs namespaced names
  (`<publisher>/<name>`), a registry of capabilities hosts publish so an
  unknown requirement is refused by name, laws limited to the default set,
  and an ABI rule for unknown capabilities in kind lists.
- **An operator policy hook:** an optional, deployment-specific rule set
  run after the built-in matcher at check point 1 ("no reaction may call
  outside this network", "every store must be persistent"), in Rego through
  `regorus` (already a dependency of the Continuous Policy,
  `components/continuous-models/policy/Cargo.toml`). It lives in the Host SDK,
  takes the normalized definition, kind lists, instance declarations and
  derived environment, and returns refusals at fields in the matcher's
  format.

**Done when:** the owner asks for either; then design it and enter the work
here.

## Plugins: shared work

These entries cover work that every source, initial-data provider and
reaction depends on: the SDK lifecycle helpers, the conformance kit, configuration
and secrets, update planning, retry and delivery rules, observability,
documentation and distribution. Plugin-specific follow-ups live under each
plugin's own entry; these entries hold only the shared part.

<a id="cw-96"></a>
<a id="source-x-01"></a>
<a id="reaction-x-01"></a>

### Make pause and stop behave the same in every plugin (CW-96, Source X-01, Reaction X-01)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

**Cleanup pass (done):** Wave H (the SSE reaction). The kit check for a paused worker-driven source stays with [DX-11](#dx-11).

The shared lifecycle helpers are in place. `PauseControl` and `PauseGate`
(`drasi_contracts::runtime::pause`, re-exported by the SDK) give an
acknowledged pause: Pause returns once every worker has reached a quiet point,
and an expired or cancelled Pause withdraws the request. `ActivationScope`
owns an activation's workers; its `stop` honours the deadline and keeps
unjoined workers so a retried Stop joins them. The PostgreSQL, MSSQL, MySQL
and SQLite sources and the profiler reaction use them, the bridge source refuses
new data with `Busy` while paused ([BR-01](#br-01)), and a Host test proves a
paused host-driven reaction receives no `handle` and its in-flight input settles
before Pause returns. Lifecycle calls refuse an already cancelled scope
before reaching the plugin.

**What remains:**

- The conformance kit checks that a paused source refuses new input; it does
  not yet observe that a paused worker-driven source emits nothing.

Done in Wave H: the SSE reaction pauses through `network-common`'s `RequestGate`
([NI-03](#ni-03)). Host-driven reactions (HTTP, gRPC, log) and sources whose only
work is network admission need no worker gate.

**Example:** a worker-driven source that keeps emitting while paused passes
the kit.

**Evidence:** `drasi-core/components/contracts/src/runtime/pause.rs`;
`drasi-core/components/plugin-sdk/src/lifecycle.rs` (`ActivationScope`);
`drasi-core/lib/tests/lifecycle/task_execution.rs:671` (paused reaction test);
`drasi-core/components/reactions/sse/src/component.rs`.

**Done when:** the kit fails a worker-driven source that emits while paused.

<a id="source-x-02"></a>
<a id="reaction-x-02"></a>
<a id="dx-11"></a>

### Give every plugin type a standard test harness and run it loaded (Source X-02, Reaction X-02, DX-11)

**Kind:** Qualification and developer experience. **Priority:** High (P0).
**Effort:** Large.

A plugin developer should be able to load their plugin and run one standard
battery of tests that shows, as far as tests can, that it behaves as its
plugin type requires and as it declares, and that it does so reliably. Such a
harness, run against every in-repo plugin, would have caught
[CW-121](#cw-121) to [CW-123](#cw-123) and the drift that [CW-127](#cw-127)
fixed.

**In place:**

- The `drasi-plugin-sdk` `testing` module has `SourceConformance` and
  `ReactionConformance`: lifecycle, pause, drain and abort stops, cancelled start,
  the full `DisposeReason` matrix, dispose after a failed initialization,
  erase, configuration round-trip and the update-assessment matrix; the reaction
  kit also checks a retry after a failure. The suites are generic over a
  `ConformanceTarget`. `LinkedTarget` wraps a linked factory; the Host SDK's
  `LoadedTarget` (`drasi_host_sdk::plugins::conformance`, feature
  `test-support`) loads a built `cdylib` and drives it through the C ABI.
  Loaded runs accept the ABI's acknowledgment of a repeated, already
  completed transition, and verify the component still works.
- About 13 plugins run a kit: the HTTP, gRPC, OTel, SQLite, SQL Server and
  mock sources and the HTTP, gRPC, SSE, log and MySQL stored-procedure reactions
  linked, and `tests/plugin_conformance.rs` runs the HTTP source and the
  capture reaction loaded on both Tokio flavours.
- `testing::providers` has smaller kits for secret stores
  (`secret_store_conformance`) and identity providers
  (`identity_conformance`), driven through the exported ABI tables. The file
  secret store and the identity test fixture use them.
- The stored-procedure reactions share a delivery protocol table
  (`storedproc-common`'s `run_protocol_table`) that each database runs in its
  live suite.

**What remains:**

1. **Kits for every plugin type.** Continuous models (including the
   Continuous Query), bootstrap providers, index providers and configuration
   stores have none; secret stores and identity providers have only the
   small provider kits.
2. **Capability-driven tests.** Prove that each capability a plugin declares
   actually holds: re-read, catch-up, the declared ordering rule, durable
   progress, pause and durability. The kits check lifecycle and
   configuration today, not what a plugin promises about its data.
3. **Crash and recovery scenarios.** Reuse the randomised subscription test
   (`drasi-core/lib/src/graph/engine/port_progress/tests/catch_up/subscription_property.rs`)
   against a real plugin: subscribe, stop, restart, crash and replace
   subscribers while it emits, and check that no subscriber loses or
   duplicates a change.
4. **Static and dynamic loading give identical results.** Run each scenario
   linked and loaded and compare the outcomes, not only pass or fail.
5. **Missing scenarios:** stop timeout followed by a successful retry;
   refusal of a stale or forged update plan (the recheck exists only in the
   ABI export, and loaded `apply` is not driven by the kit); a paused
   worker-driven source emitting nothing ([CW-96](#cw-96)); a crashed subscriber for durable
   reactions; an oversized batch ([Reaction X-06](#reaction-x-06)); dispose while
   running. For dispose while running, 11 plugins refuse and 5 stop
   themselves. The cleanup pass adds one SDK guard with one message; the kit
   then checks it.
6. **Adoption.** Every in-repo plugin runs its kit, linked and loaded, on
   both Tokio flavours. Not yet: the PostgreSQL, MySQL, counter and bridge
   sources; the bridge, profiler and PostgreSQL and SQL Server
   stored-procedure reactions (beyond the protocol table); the capture reaction
   linked; and every bootstrap provider, continuous model, index provider and
   configuration store.
7. **Publish** the kits and the loaded driver as a supported vendor surface,
   with documented steps. The Host pipeline suite hard-codes Core package
   names in `plugin_package`, so it cannot run a vendor plugin
   ([Source X-10](#source-x-10)).

The wider ABI contract matrix is [CW-41](#cw-41); delivery reactions are
[SP-12](#sp-12) and the network reactions' loaded runs [NI-07](#ni-07).

**Example:** the PostgreSQL source has never run a kit, linked or loaded, and
nothing checks that it delivers what it declares after a crash.

**Evidence:** `drasi-core/components/plugin-sdk/src/testing.rs`
(`ConformanceTarget`, `LinkedTarget`, `SourceConformance`, `ReactionConformance`);
`drasi-core/components/plugin-sdk/src/testing/providers.rs`;
`drasi-core/components/host-sdk/src/plugins/conformance.rs`;
`drasi-core/components/host-sdk/tests/plugin_conformance.rs`;
`drasi-core/components/host-sdk/tests/plugin_pipeline/main.rs:60-69`.

**Done when:** each plugin type has a kit covering its lifecycle, declared
capabilities and crash recovery; every in-repo plugin passes its kit linked
and loaded on both Tokio flavours with identical results; and a vendor can
run the kit against their own library from published crates with documented
steps.

<a id="source-x-03"></a>
<a id="reaction-x-09"></a>

### Finish shared configuration, secret and credential support (Source X-03, Reaction X-09)

**Kind:** Improvement. **Priority:** High (P1). **Effort:** Medium.

In place:

- Nested schemas: object members (`config::Field::object`), array items
  (`config::Field::array`) and map values (`config::Field::map`) with nested
  descriptions, defaults, limits and allowed values in `configuration-v1`;
  conditional requirements (`config::Condition`) and form hints (`config::Ui`,
  published as `x-ui:*`), rendered as JSON Schema by
  `PluginComponentFactory::configuration_schema()`.
- References at any depth: `ConfigurationValue::Object` and `Array` carry
  references in nested positions, `ConfigurationValue::Fallback` is a reference
  with a default (`${NAME:-default}`), and the graph refuses a literal, an
  environment reference or a default at a secret position before resolution.
  The Host SDK's `ConfigurationReferences` converts the shorthand forms
  (`host-sdk/tests/configuration_references.rs`); object-valued secrets resolve
  per value or as one JSON secret.
- Credentials (Reaction X-09): sources, continuous models and reactions bind an
  `identity` resource when their factory declares activation or on-demand
  credentials ([CW-118](#cw-118)).
- The semantics are documented in the SDK guide (`plugin-sdk/README.md`,
  "References, secrets and environment defaults"). Configuration keys are
  lowerCamelCase at every level, checked by the conformance kits'
  `configuration_round_trip`, and nested configuration types use
  `deny_unknown_fields`.

**What remains:**

- Publish nested schemas for settings that are still opaque objects (the HTTP
  source's webhook `cors` and `mappings`, [HT-08](#ht-08), and the database
  sources' TLS objects).
- Add a redacting `Debug` helper for configuration types.
- Replace the stored-procedure reactions' hand-written shape check of
  `routes`/`defaultTemplate`, needed because `reaction-common`'s `TemplateSpec`
  flattens its extension.
- Split `ioTimeoutMs` into a connect timeout and a read (command) timeout,
  as SQL Server and the stored-procedure reactions have
  (`connectTimeoutMs`, `commandTimeoutMs`). In the MySQL and PostgreSQL
  sources and bootstrap providers one `ioTimeoutMs` bounds connection setup
  and every catalog query, feedback write and packet exchange. Review 3
  decision 6 kept it for now and documented it as covering both; splitting it
  changes the behaviour at each use.

**Example:** a webhook route's HMAC secret under `webhooks.routes[].auth` is
a secret reference, because the HTTP source declares it as a secret member of
the nested schema; its `mappings` are still an opaque array, so a tool cannot
check them before the source does.

**Evidence:** `drasi-core/components/plugin-sdk/src/config.rs`
(`Schema`, `Field`, `PublishedSchema`, `PublishedField`);
`drasi-core/lib/src/graph/engine/specification.rs` (`ConfigurationValue`,
`validate_value`, `resolve_value`); `drasi-core/components/host-sdk/src/management/references.rs`.

**Done when:** the plugins with opaque nested settings publish them.

<a id="source-x-04"></a>
<a id="reaction-x-10"></a>

### Make update planning reachable for real plugin changes (Source X-04, Reaction X-10)

**Kind:** Issue. **Priority:** Medium (P1). **Effort:** Medium.

Plugins implement `plan_update`, but the Host adapter refuses to ask a
factory that binds its own inputs, so "supports lifecycle" does not mean a
plugin can be reconfigured.

**Done:** configurations that hold references are assessed by comparing the
references, not resolved values
(`drasi-core/components/host-sdk/src/plugins/factory/assessment.rs`). The
same reference at the same setting on both sides is the same placeholder, so
the plugin sees that setting unchanged: its default when it has one, else a
value of the setting's type. A different reference at a text setting is a
different placeholder, so the plugin sees a change. A different reference at
a setting that is not text is refused, naming the setting. Applying an
approved update checks the stored recipe against the object's resolved
configuration with references standing for any value. Test:
`update_planning_compares_secret_references_instead_of_refusing_them` (the
HTTP delivery reaction with a secret `token`). Since the compatibility work
(10 December 2026, spec 7.3), DrasiLib classifies a change from the
fingerprints the factory declares (`fingerprint_change` in
`lib/src/management/runtime/update_planning.rs:106`, `change_class` in
`lib/src/graph/engine/update_plan.rs`); a built component is also asked
through its `assess` (`components/plugin-sdk/src/component.rs:225`, reached
from `update_planning.rs:1050-1067`). Re-check the items below against that
planning before starting.

**What remains:**

- A shared rule for what each change kind returns (`Replace`/`Recreate`,
  `Preserve`/`Reset`/`Rebootstrap`), applied by every plugin's `plan_update`,
  with tests. `Rebootstrap` acceptance is [CW-92](#cw-92); live input
  rebinding is [CW-94](#cw-94).
- Say in the SDK guide which changes a vendor can expect to apply live.
- A placeholder for an environment reference without a default at a text
  setting the plugin parses (a URL, for example) fails the plugin's own check;
  such a setting is assessed only through the live object or by replacement.

**Evidence:** `drasi-core/components/host-sdk/src/plugins/factory/component_factory.rs`
(`binds_inputs` rejection in `plan_update`).

**Done when:** each plugin's plan follows the shared rule and is tested, and
the guide lists the supported live changes.

<a id="source-x-05"></a>
<a id="source-x-06"></a>
<a id="reaction-x-05"></a>

### Share one retry, backoff and error-classification policy (Source X-05, Source X-06, Reaction X-05)

**Kind:** Improvement. **Priority:** Medium (P1). **Effort:** Medium.

**Cleanup pass (done):** Wave H (the bridge reaction, [BS-01](#bs-01)) and Wave J (typed error kinds instead of message text).

Reaction delivery already has one model: a reaction classifies a failed delivery with
`DeliveryFailure` (transient, permanent or skipped), and the graph retries a
transient failure in place with bounded backoff. The stored-procedure reactions
make one attempt per call and rely on it.

**Done** (`568af54b`, part of [CW-127](#cw-127)): one backoff policy,
`drasi_contracts::runtime::reconnect`, in a family-neutral crate:

- Equal jitter: retry `n` waits a uniform time between half and all of its
  ceiling, `initial * 2^n` capped at `max`, so no retry follows a failure at
  once.
- A requested delay such as `Retry-After` raises the backoff and never lowers
  it (`Backoff::next_delay_after`). The graph still caps a destination's
  requested delay at 600 s, and a budgeted sequence ends when the next delay
  would pass its budget.
- Users: DrasiLib's reaction delivery (`graph/engine/reaction_delivery.rs`,
  `backoff`), which also retries the network reactions (each makes one attempt
  per call), SQL Server's snapshot
  cleanup, and the PostgreSQL, MySQL and SQL Server source workers'
  reconnects (`BackoffPolicy::reconnect` with the shared `RECONNECT_INITIAL`
  250 ms and `RECONNECT_MAX` 30 s), and the HTTP bootstrap provider
  (`reconnect::delay` from the configured retry delay up to 60 s, raised to a
  429 or 503 `Retry-After`, `2821cbf0`).

**What remains:**

- PostgreSQL and MySQL treat a transport failure at Start as retryable through
  the shared rule (R2C-01). Their transient server codes (for example
  PostgreSQL 57P03, MySQL 1040) are now classified
  (`postgres-common/src/capture/error.rs`, `transient_sqlstate`;
  `mysql-common/src/capture/errors.rs`). **Unverified:** whether Start uses
  that classification. SQL Server's classifier retries its codes. Give each
  database one hook for its server codes.
- A typed error taxonomy (transient, permanent, configuration, authentication)
  that maps onto `DeliveryFailure` for deliveries and onto `LifecycleError`
  kinds for activation failures, replacing message-text matching.

**Evidence:** `drasi-core/components/contracts/src/runtime/reconnect.rs`;
`drasi-core/components/reactions/bridge/src/component.rs:253-317`;
`drasi-core/components/postgres-common/src/connection.rs`;
`drasi-core/components/storedproc-common/src/driver.rs:12-16`;
`drasi-core/lib/src/graph/engine/reaction_delivery.rs` (the graph's
delivery-failure model).

**Done when:** every plugin that retries uses `drasi_contracts::runtime::reconnect`,
and errors are classified by type, not message text.

<a id="reaction-x-03"></a>
<a id="reaction-x-04"></a>
<a id="reaction-x-07"></a>

### Apply one delivery contract to all reactions (Reaction X-03, Reaction X-04, Reaction X-07)

**Kind:** Improvement. **Priority:** Medium (P1). **Effort:** Medium.

Reactions use three delivery styles (host-driven `DeliveryRunner`, plugin-owned
durable delivery, and best-effort) without one documented rule for choosing
between them or for idempotency. Vendors writing a database reaction have to work
out the delivery contract themselves.

**What remains:**

- Document the choice rule and the duplicate/loss outcome of each style in the
  reaction guide, with a database-reaction lesson (row mapping, transaction per batch,
  acknowledgement after commit).
- An idempotency-key rule for remote reactions that cannot deduplicate, used by
  future ports.
- Move remaining reactions that fit the host-driven profile onto
  `DeliveryRunner` (plugin parts sit with each plugin).

**Example:** a vendor's reaction acknowledges before its database commit; on crash
the change is lost, and nothing in the guide warns against it.

**Evidence:** `drasi-core/components/reactions/STANDARD.md`;
`drasi-core/components/plugin-sdk/src/component/delivery_reaction.rs:76`.

**Done when:** the guide states the rule and outcomes; new reactions follow it; and
the kit's crash case checks the declared outcome.

<a id="reaction-x-06"></a>

### Set shared limits for batches and large inputs (Reaction X-06)

**Kind:** Improvement. **Priority:** Medium (P1). **Effort:** Small.

Reactions handle oversized inputs differently, and some reject a batch by size
alone. The shared rule is: split rather than reject on size, and apply a
timeout to each external command.

**What remains:** write the rule into the reaction guide and add a kit scenario with
an oversized batch. Per-plugin adoption is in [CW-44](#cw-44) and each plugin
entry.

**Example:** a 50,000-row result change arrives at a storedproc reaction; it should
be split into bounded calls, each with a timeout.

**Evidence:** `drasi-core/components/reactions/STANDARD.md`.

**Done when:** the rule is documented and the kit checks it.

<a id="source-x-07"></a>
<a id="reaction-x-11"></a>

### Report readiness and metrics from plugins (Source X-07, Reaction X-11)

**Kind:** Improvement. **Priority:** Medium (P1). **Effort:** Medium.

Several plugins discard their `ControlSender`, so they never report
not-ready while a connection is down. The SDK now has a metric facility
(`ConstructionContext::plugin_metrics`,
`drasi-core/lib/src/graph/engine/specification.rs:1157`, and
`ScopedMetricEmitter`,
`drasi-core/components/contracts/src/telemetry/scoped_metrics.rs:26`;
documented in `drasi-core/components/plugin-sdk/README.md:111-113`),
but no connector plugin uses it yet. Plugin logs already reach the Host
([CW-24](#cw-24)).

**What remains:**

- Use `ControlSender::ready`/`not_ready` in every plugin with an external
  connection.
- Agree shared metric names (events, failures, retries, reconnects, lag) and
  emit them from the connector plugins through `plugin_metrics`, feeding
  [CW-26](#cw-26).

**Example:** the gRPC reaction's endpoint goes down; the component still reports
ready because the reaction dropped its `ControlSender`.

**Evidence:** `ControlSender` discarded in `Factory::create` at
`drasi-core/components/reactions/grpc/src/lib.rs:101`,
`.../sources/postgres/src/lib.rs:220`, `.../sources/mysql/src/lib.rs:278`,
`.../sources/mssql/src/lib.rs:164`, `.../sources/http/src/lib.rs:109`,
`.../sources/grpc/src/lib.rs:112`, `.../sources/otel/src/lib.rs:113`,
`.../sources/counter/src/lib.rs:76`, and the stored-procedure reactions
`.../reactions/storedproc-mysql/src/lib.rs:99`, `storedproc-postgres/src/lib.rs:139`
and `storedproc-mssql/src/lib.rs:102`. The stored-procedure reactions report Ready
while their database is down, failing deliveries transiently instead. No
connector under the `drasi-core/components/` plugin folders calls
`plugin_metrics`.

**Done when:** connected plugins report readiness and emit the agreed metrics,
and a test observes both through the Host.

<a id="source-x-09"></a>
<a id="reaction-x-14"></a>

### Correct shared plugin documentation (Source X-09, Reaction X-14)

**Kind:** Issue. **Priority:** Medium (P1). **Effort:** Small.

The shared documents state the current versions: plugin ABI 0.1.0, which
before 1.0 loads only a library with the same major and minor, and wire
version 1. They also say that plugin libraries stay loaded for the life of the
process. `plugin-sdk/tests/documented_abi_version.rs` passed while several
documents still quoted old versions, because it:

- reads only five named documents and the files under
  the plugin folders under `components/`;
- finds a version only directly after `ABI `, `ABI is ` or `wire version `, so
  it missed "wire version is **2**", "ABI (0.18" and "wire-version-2";
- still accepts the retired legacy ABI 0.19 wherever a document quotes it.

A version scan also cannot catch a stale rule, such as "binaries built for
another ABI major are rejected". Only some plugins have `DESIGN.md` and
`CONFIGURATION.md`.

**What remains:**

- Widen the check: accept the phrasings above, refuse the retired legacy ABI
  outside `components/legacy/`, and scan every document
  that quotes a version, including the data-design doc.
- Require both documents for every plugin (per-plugin READMEs are plugin
  work).

**Example:** "wire version is **2**" passed the check until it was corrected by
hand.

**Evidence:** `drasi-core/components/plugin-sdk/tests/documented_abi_version.rs:36-98`;
`drasi-core/components/plugin-abi/src/lib.rs:28-33,77-83`.

**Done when:** the check fails on each stale form above, and every plugin has
both documents.

<a id="source-x-10"></a>
<a id="reaction-x-15"></a>

### Run every plugin through named CI jobs (Source X-10, Reaction X-15)

**Kind:** Qualification. **Priority:** Medium (P1). **Effort:** Medium.

Most test infrastructure work is already tracked: CI gates in
[CW-85](#cw-85), loaded-library checks in [CW-41](#cw-41), recovery in
[CW-14](#cw-14) and build churn in [CW-87](#cw-87). The shared remainder is
that the Host pipeline test maps only five Core plugins.

**What remains:** replace the hard-coded `plugin_package` map with a manifest
covering all plugins, and give each database plugin a named CI job that
reports "not run" when its container is unavailable.

**Example:** a new source cannot be loaded by the pipeline suite without
editing a `match` arm.

**Evidence:** `drasi-core/components/host-sdk/tests/plugin_pipeline/main.rs:60-69`.

**Done when:** all plugins load in the pipeline suite and each has a named
job.

<a id="dx-1"></a>
<a id="dx-5"></a>

### Provide a standalone plugin starter (DX-1, DX-5)

**Kind:** Improvement. **Priority:** High (P0). **Effort:** Large.

No plugin project can be built outside the Core checkout. Counter's
manifest inherits workspace settings, and the developer book's project uses
path dependencies into `drasi-core`.

**What remains:**

- A standalone project with a source and reaction, registry-versioned
  manifests, the export feature, a fake database adapter, and Host SDK
  dependencies only in the test harness.
- One evolving lesson: emit a change, see query output, write a destination
  row, then swap in a real driver.
- Lessons for snapshot plus CDC (handover, checkpoint and resume) and for a
  database reaction (mapping and delivery contract, see
  [the delivery entry](#reaction-x-03)).
- A release gate that builds the starter from an empty directory using only
  published crates.

**Example:** a vendor copies `sources/counter`; it fails to build because
`version.workspace = true` has no workspace.

**Evidence:** `drasi-core/components/sources/counter/Cargo.toml`;
`drasi-core/lib/docs/developer-guide/stockroom/Cargo.toml:24-28`.

**Done when:** the starter builds and passes the conformance kit from an empty
directory with published crates, as a maintained release gate.

<a id="dx-10"></a>

### Support third-party packaging and discovery (DX-10)

**Kind:** Improvement. **Priority:** Medium (P1). **Effort:** Medium.

The packaging tool is Core's `xtask`, which is not published, and the Host
loader only discovers files named `libdrasi_*` or `drasi_*`.

**What remains:** a versioned packaging tool or build image that generates
plugin OCI metadata and signs artifacts; discovery that does not depend on the
`drasi` filename prefix (or a documented rule); a supported platform matrix.
Server deployment recipes are Server work.

**Example:** a valid `libacme_db.so` in the plugin directory is skipped with a
warning.

**Evidence:** `drasi-core/xtask/Cargo.toml:7`;
`drasi-core/components/host-sdk/src/loader.rs:784`.

**Done when:** a vendor packages, signs and loads a non-`drasi`-named library
with published tools.

<a id="cw-103"></a>

### Review the initial-data providers and continuous models (CW-103)

**Kind:** Investigation. **Area:** Plugins. **Priority:** Medium.
**Effort:** Large.

The production reviews covered the sources and reactions. The
initial-data providers and continuous models have not been reviewed, so their
lifecycle, erase, update planning, configuration, failure handling and
documentation gaps are unknown and untracked.

- Initial-data providers: `http`, `mssql`, `mysql`, `postgres` and `sqlite`
  (`drasi-core/components/bootstrap/*`). The
  PostgreSQL provider was only changed to share its source's flat
  configuration and managed slot identity.
- Continuous models: `arithmetic`, `middleware`, `query` and `view`
  (`drasi-core/components/continuous-models/*`). `query`
  implements update planning; none of the four has `DESIGN.md` or
  `CONFIGURATION.md`.

**Progress:** the providers' declarations and pairing were reworked
(`bootstrap/STANDARD.md`):
every bootstrap factory has a pure `describe` the Host forwards unchanged;
paired providers (PostgreSQL, MySQL, SQL Server, SQLite coordinated) are
opened by their source's coordinator through a declared protocol checked when
the edge binds; unpaired providers take their element namespace and stream
from the graph relation instead of `source`/`stream` keys; the SQLite file
snapshot declares its element identities and is refused on a source with
other tables or keys; quiescent-versus-durable completion is checked at
binding; queries pass their labels and providers select tables and endpoints
by them; `PluginBootstrapProvider` is split into required
`QuiescentBootstrapProvider` and `DurableBootstrapProvider` hooks.

The continuous models now have a standard
(`continuous-models/STANDARD.md`: ports, declared
descriptions and keyed inputs, lifecycle, durable output with
`delivery_completed`/`resume_delivery`, bootstrap relay and status,
transactions, management). The Continuous Middleware and Continuous View share one
implementation (`middleware-common`: pipeline,
configuration options and a constant kind list) instead of two copies, and
declare their kinds (`decoder`, `map`, `parse_json`, `promote`, `relabel`; the
first, third and fourth were previously missing from the path) as a
constraint on `middleware[].kind` in the published configuration schema,
checked when the graph binds the component. The view adds its insert-only map
restriction to the same schema. The Continuous Query publishes its middleware
registry's kinds the same way (`ConfigurationConstraint::middleware_declarations`).
The middleware continuous model has unit tests for declared kinds, duplicate and
undeclared pipeline names, fan-out and failure latching.

**What remains:** review each plugin against the reaction and source
standards (lifecycle hooks, erase, update planning, configuration and secrets,
retries, tests, documentation) and record the findings as per-plugin entries
here, as the source and reaction sections do. Port the container suites that
still construct coordinated providers outside the graph
(`components/sources/postgres/tests/live_transactions`,
`host-sdk/tests/mysql_components/`,
`host-sdk/tests/fixtures/mysql`, `host-sdk/tests/fixtures/mssql`)
to the paired path: create the source's coordinator
(`PluginComponentFactory::create_source_bootstrap`) and open providers with
`create_paired_subscriber_provider`, or wire the provider node into the graph.

Done for configuration: the standalone PostgreSQL snapshot is flat camelCase
with published defaults (PGA-10); the SQL Server, MySQL and PostgreSQL
bootstrap schemas are built from the same option lists as their sources
(`drasi_{mssql,mysql,postgres}_common::…::definition::options`; MSA-6,
MYA-10); the HTTP provider's hand-written key allow-list is gone and the
`drasi_http_common` bootstrap types are camelCase with `deny_unknown_fields`
at every level, refused at `declare` (HTA-12). The Continuous Query's keys
are camelCase (`outboxCapacity`, `sourceTransactions`, `resetConfiguration`).

**Example:** whether a SQLite initial-data provider stopped mid-snapshot
releases its read transaction within the stop deadline is not known.

**Evidence:** no `DESIGN.md` or `CONFIGURATION.md` in any of these crates.

**Done when:** each provider and continuous model has been reviewed and its open
work is listed here.

## Sources

Each source has its own section. Work shared by every plugin is under
[Plugins: shared work](#plugins-shared-work).

<a id="plugin-source-postgres"></a>
<a id="cw-102"></a>

### PostgreSQL source

`drasi-core/components/sources/postgres` (with `drasi-core/components/postgres-common` and `drasi-core/components/bootstrap/postgres`). Production-ready: real Pause, Drain/Abort stop, managed updates, erase of managed slots, reconnection in every mode, typed failures, activation credentials and schema discovery are implemented; behaviour is in its [DESIGN.md](../../components/sources/postgres/DESIGN.md) and [CONFIGURATION.md](../../components/sources/postgres/CONFIGURATION.md). The items below are the remaining follow-ups (formerly CW-102).

<a id="pg-truncate-reset"></a>

#### Handle TRUNCATE with a typed reset (Source D-9 follow-up)

**Related review finding:** [CR-A02](#cr-a02) is this same remaining reset
capability.

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

A publication that publishes TRUNCATE is refused at start. A TRUNCATE of a selected table published later (after `ALTER PUBLICATION`) fails the source with a typed `SourceFailure::Unsupported` before anything of its transaction is published; a TRUNCATE of only unselected tables is ignored. The legacy source tolerated TRUNCATE (and silently diverged). Operators must recreate publications without TRUNCATE, which the default `CREATE PUBLICATION` does not do. The graph has no typed source reset that would let downstream queries rebuild from a fresh snapshot.

**What remains:** a typed source reset in the graph contracts that forces downstream queries to rebuild from a fresh snapshot; emit it on TRUNCATE, then allow publications that publish TRUNCATE.

**Example:** `CREATE PUBLICATION p FOR TABLE orders` (default `publish` includes truncate) is refused until it is recreated `WITH (publish = 'insert, update, delete')`.

**Evidence:** "Unsupported" section of `drasi-core/components/sources/postgres/DESIGN.md`; `drasi-core/components/postgres-common/src/capture/transaction.rs` (`WalMessage::Truncate`); live test `postgres_runtime_truncate_fails_typed_without_partial_publication`.

**Done when:** a TRUNCATE on a published table produces a reset that rebuilds affected queries, covered by a live test.

<a id="pg-10"></a>

#### Offer opt-in whole-row identity for keyless tables (PG-10, Source D-10)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

Tables without a usable key are rejected (documented). The legacy source assigned random IDs, which broke updates and deletes. Some users have keyless tables with `REPLICA IDENTITY FULL`.

**What remains:** an opt-in mode that derives a stable element ID from the full row for tables with `REPLICA IDENTITY FULL`, with its duplicate-row limitation documented.

**Example:** a log table with no primary key and `ALTER TABLE events REPLICA IDENTITY FULL` can be selected only after opting in.

**Evidence:** `drasi-core/components/sources/postgres/DESIGN.md:167-176`.

**Done when:** the opt-in works in a live test, including update and delete, and stays off by default.

<a id="pg-30"></a>
<a id="pg-33"></a>
<a id="pg-34"></a>
<a id="pg-35"></a>

#### Complete PostgreSQL qualification (PG-30, PG-33, PG-34, PG-35)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Medium.

The live suite runs against both the static plugin and the built library, but several claimed behaviours have no test.

**What remains:**

- Run the SDK conformance kit (`SourceConformance`, `drasi-core/components/plugin-sdk/src/testing.rs`) for each factory on both Tokio flavours.
- Live tests: activation credentials through the built library; the refusal of PostgreSQL 12; a fault injected mid-transaction with reconnect in rows and shared modes; SQLSTATE 55006 classification.
- Add the rows and shared modes to the [CW-14](#cw-14) crash matrix.

**Example:** `cargo test -p drasi-source-postgres --test live_transactions -- --ignored` should include a case that kills the walsender between `BEGIN` and `COMMIT` of a rows-mode source and checks that no change is lost or duplicated.

**Evidence:** conformance kit used only by `drasi-core/components/sources/{http,grpc}/src/tests.rs`; live suite `drasi-core/components/sources/postgres/tests/live_transactions/` has no activation-credential or version-refusal case.

**Done when:** the kit and the listed live tests pass in a named CI job ([CW-85](#cw-85)).

<a id="pg-observability"></a>

#### Report PostgreSQL readiness and metrics (Source X-07)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small to medium.

The source logs through `log` but reports no metrics, and its factories drop the `ControlSender`, so reconnect attempts and replication lag are invisible to the host.

**What remains:** report retrying/ready status through the `ControlSender`; emit the shared source metric set ([CW-26](#cw-26)): changes, transactions, bytes, LSN lag, reconnects.

**Example:** during a 30-second reconnect loop the instance status stays "running" with no indication it is retrying.

**Evidence:** `_control: ControlSender` unused at `drasi-core/components/sources/postgres/src/lib.rs:220` (shared by every factory the source registers).

**Done when:** retry status and the metrics appear for a running source and are covered by a test.

<a id="plugin-source-mysql"></a>

### MySQL source

`drasi-core/components/sources/mysql` (engine in `drasi-core/components/mysql-common/src/capture`; live suite in `drasi-core/components/sources/mysql/tests/live_replication`). Production-ready: reconnection with a dead-peer watchdog, a DDL policy that ignores unrelated statements, real Pause, Drain/Abort stop within the host deadline, erase, managed updates, flat configuration with only `password` and the TLS client key secret, activation credentials, extended types and typed failures are implemented; behaviour is in its [DESIGN.md](../../components/sources/mysql/DESIGN.md) and [CONFIGURATION.md](../../components/sources/mysql/CONFIGURATION.md). The items below remain.

<a id="my-14"></a>

#### Report MySQL readiness to the host and emit metrics (MY-14, Source X-07)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Small to medium.

Readiness changes (streaming, reconnecting, failed), retries, skipped tables and adopted schema changes are only logged. The `ControlSender` is dropped because the factories declare no control interface, so the host never sees the source's readiness, and it emits no metrics through the SDK metric facility.

**What remains:** report readiness through the host (as the SQLite source does through its `ControlSender`); the shared metric set ([CW-26](#cw-26), [Source X-07](#source-x-07)) including binlog lag, through `plugin_metrics`.

**Evidence:** `drasi-core/components/sources/mysql/src/lib.rs:118-121`; `drasi-core/components/sources/mysql/DESIGN.md:258-265`.

**Done when:** readiness changes are visible to the host and metrics are emitted under test.

<a id="my-15"></a>

#### Carry GTIDs in MySQL checkpoints (MY-15)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

GTIDs are used only for the initial start position; checkpoints store file/offset bound to `@@server_uuid`, so a reconnect to a different server fails with `SourceFailure::Unsupported` and a failover needs a new source. This is a new capability, not parity: the legacy source stored one transaction's GTID (`uuid:gno`) as its "GTID set" and resumed with it, which the server treats as the executed set and would have resent almost every retained transaction. Refusing a failover is the safer current behaviour.

**What remains:** store the GTID set with each checkpoint and resume by GTID when the server UUID changes.

**Evidence:** `MySqlStartPosition::Gtid` `drasi-core/components/mysql-common/src/capture.rs:183`; server UUID check `drasi-core/components/mysql-common/src/capture/source/worker.rs:182-185`; `drasi-core/components/sources/mysql/DESIGN.md:267-280` (Unsupported).

**Done when:** a failover test resumes on the new primary without loss.

<a id="my-38"></a>

#### Give the MySQL bootstrap providers activation credentials (MY-38)

**Kind:** Issue. **Priority:** Medium. **Effort:** Medium.

The MySQL source can take its login from activation credentials, but the bootstrap providers connect with their literal `user` and `password` only. A source that uses an identity provider therefore cannot be paired with a password-less provider. This is the MySQL counterpart of [MS-22](#ms-22) and needs the same SDK and Host change.

**What remains:** the coordinated providers now connect with the paired source's current activation credentials (the source's coordinator shares them, [MY-16](#my-16)). The standalone `drasi.mysql/snapshot` still connects with its literal login; pass it activation credentials or document that standalone initial loading needs a literal login. (The MySQL source's erase connects to nothing, since it owns no server-side state, so unlike the PostgreSQL and SQL Server sources it needs no `DisposeContext::credentials`.)

**Evidence:** `drasi-core/components/bootstrap/mysql/src/config.rs` (`user`, `password`; no credential context).

**Done when:** a provider authenticates with provider-supplied credentials in a test, or the limit is documented in the source and bootstrapper docs.

<a id="my-17"></a>
<a id="my-18"></a>
<a id="my-19"></a>

#### Split the largest MySQL engine functions (MY-17, MY-18, MY-19, Source X-08)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small to medium.

**Cleanup pass (done except Wave L/M):** Wave L (the function splits) and Wave K (plain worker-handle fields).

The factories are table-driven, the native build has one TLS stack (`mysql_async`/rustls only with the `storedproc` feature) and failures are typed `SourceFailure`s. Some engine functions are still long and hard to review.

**What remains:** split `Binlog::decode_inner` (about 250 lines). Done: `prepare_connection` is about 100 lines and the worker fields are plain owned fields.

**Evidence:** `drasi-core/components/mysql-common/src/capture/binlog.rs:715`.

**Done when:** no engine function is longer than a reviewer can follow, and worker handles are plain fields.

<a id="my-36"></a>

#### Decide what an untracked MySQL source does under restored persistent queries (MY-36)

**Kind:** Decision. **Priority:** Medium. **Effort:** Small.

An untracked (volatile) MySQL factory keeps no position: after a restart it starts again at `startFrom` (for example the end of the binary log). When its queries use a persistent index provider, the restart restores the queries' rows instead of taking a new snapshot, so changes made while the graph was stopped are never seen and the restored rows stay stale until the next change to them. Nothing refuses or warns about this pairing.

The live test that covers it was changed to expect this: with the untracked factory the offline update is asserted to be missing after restart, while the coordinated (tracked) factory replays it.

The untracked factories claim no `persistence` (and the tracked ones require `persistence` of their progress slot), so the fact is declared. The graph does not act on it: query inputs are unkeyed and no edge check compares a producer's `persistence` with the consuming query's, so the pairing is still accepted.

**What remains:** an owner decision: either document the behaviour as intended for untracked factories (the MySQL DESIGN.md describes it), or add the edge rule (CW-106): a query that provides `persistence` requires its inputs' producers to provide it too, and the graph refuses the edge at binding. The rule would apply to every volatile source (HTTP, gRPC, SQLite `changes`, PostgreSQL volatile rows), not only MySQL.

**Example:** stop a graph whose `drasi.mysql/changes` source feeds a RocksDB-backed query, run `UPDATE items SET value='offline' WHERE code=3`, start again: the query still shows the old value, and only a later update reaches it.

**Evidence:** `drasi-core/components/host-sdk/tests/mysql_components/parity.rs:604` (`manual_keys`; assertion at `:688`, `rows(result)?.contains(&offline) == coordinated`).

**Done when:** the decision is recorded, and either the behaviour is documented with that test as its proof or the pairing is refused with a test.

<a id="my-30"></a>
<a id="my-31"></a>
<a id="my-32"></a>
<a id="my-33"></a>

#### Qualify the MySQL source (MY-30, MY-31, MY-32, MY-33)

**Kind:** Qualification. **Priority:** High. **Effort:** Medium.

Live tests through the in-process wrapper now cover erase twice, a pause longer than server timeouts, reconnection after the server kills replication, DDL on unselected and selected tables, TRUNCATE, large transactions and database-wide selection with unsupported tables and extended types; the Host family suite passes linked and loaded. The plugin crate itself runs only database-free metadata, round-trip, lifecycle and assess tests, without the SDK conformance kit.

**What remains:**

- Run the SDK conformance kit (`SourceConformance`) for every factory, linked and through the loaded library, on both Tokio flavours.
- Fault injection not yet covered: a proxy kill and a half-open connection detected by the dead-peer watchdog.
- Credential rotation through activation credentials across a restart; a duplicate `serverId`; one live test per decoded type (spatial, `VECTOR`, non-UTF-8 character sets beyond latin1).

**Evidence:** `drasi-core/components/sources/mysql/src/tests.rs`; `drasi-core/components/sources/mysql/tests/live_replication/production.rs`.

**Done when:** these pass and run in a named CI job ([CW-85](#cw-85)).

<a id="plugin-source-mssql"></a>

### SQL Server source

`drasi-core/components/sources/mssql` (engine in `drasi-core/components/mssql-common/src/capture`). One pull-based CDC factory (`drasi.mssql/changes`) with real Pause, Drain/Abort stop, reconnection, managed updates, erase of owned snapshot markers, flat configuration, activation credentials (including Entra ID tokens) and typed failures; behaviour is in its [DESIGN.md](../../components/sources/mssql/DESIGN.md) and [CONFIGURATION.md](../../components/sources/mssql/CONFIGURATION.md). It is verified with unit tests against an in-memory database seam and database-free Host checks only: live qualification against a real server is deferred by an owner decision ([MS-30](#ms-30), [CW-78](#cw-78)), so it is not yet qualified for production.

<a id="ms-06"></a>
<a id="ms-20"></a>

#### Add a SQL Server column-exclusion list (MS-06, MS-20)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

No column type rejects a table any more, and decimals keep their precision, but every captured column is always read, including bulky `xml`, `varbinary(max)` or `nvarchar(max)` columns a query never uses.

**What remains:** an optional per-table column-exclusion list that leaves excluded columns out of change and bootstrap reads, refusing exclusion of key columns.

**Evidence:** `drasi-core/components/sources/mssql/DESIGN.md:285-294` (Known limitations).

**Done when:** an excluded column is neither read nor emitted, in a test, and excluding a key column is refused.

<a id="ms-15"></a>

#### Verify split-update and command-ID grouping on a real server (MS-15)

**Kind:** Investigation. **Priority:** Medium. **Effort:** Small.

The pager fails a group with more than two images or an unpaired before/after image with a typed `Unsupported` error. Whether SQL Server emits split updates (delete + insert for key changes) or several `__$command_id` rows for one LSN/seqval in practice has not been checked, and the SQL text and commit-time conversion have never run against a real server.

**What remains:** reproduce on a real server (part of [MS-30](#ms-30)), then decode those cases instead of failing.

**Evidence:** `drasi-core/components/sources/mssql/DESIGN.md:114-121`; `drasi-core/components/mssql-common/src/capture/paging.rs`.

**Done when:** primary-key updates and multi-statement transactions stream correctly in a live test.

<a id="ms-16"></a>
<a id="ms-17"></a>
<a id="ms-18"></a>
<a id="ms-19"></a>

#### Report SQL Server readiness to the host and emit metrics (MS-16, MS-17, MS-18, MS-19, Source X-07)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small to medium.

The engine sits behind a database seam with typed failures, but readiness, reconnect attempts and held subscribers are only logged: the factory drops its `ControlSender`, and it emits no metrics.

**What remains:** readiness and reconnect status through the host; metrics ([CW-26](#cw-26), [Source X-07](#source-x-07)) such as poll lag and page sizes, through `plugin_metrics`.

**Evidence:** `drasi-core/components/sources/mssql/src/lib.rs:132-138`; `drasi-core/components/sources/mssql/DESIGN.md:278-283`.

**Done when:** status changes are visible to the host and metrics are emitted under test.

<a id="ms-22"></a>

#### Give the SQL Server bootstrap providers activation credentials (MS-22)

**Kind:** Issue. **Priority:** Medium. **Effort:** Medium.

The source can take its login from activation credentials, including a Microsoft Entra ID token, but bootstrap factories receive no activation credentials. The paired providers therefore always need a literal `user` and `password` (a secret reference), and a provider configured without them is refused.

**What remains:** the coordinated `drasi.mssql/coordinated-bootstrap` provider is now opened by the source's coordinator and authenticates with the source's current activation credentials, including an Entra ID token. The standalone `drasi.mssql/snapshot` still needs a literal SQL login. (The source's own erase already connects with the freshly resolved credentials of the erasing dispose, `DisposeContext::credentials`, so a source rebuilt after a restart erases its markers without starting.)

**Example:** an Azure SQL database with SQL authentication disabled can stream changes through the source with an Entra ID token, but its initial data cannot be loaded.

**Evidence:** `drasi-core/components/bootstrap/mssql/src/lib.rs`; `drasi-core/components/bootstrap/mssql/README.md`.

**Done when:** a provider authenticates with provider-supplied credentials in a test, or the limit is documented in the source and bootstrapper docs.

<a id="ms-30"></a>
<a id="ms-31"></a>
<a id="ms-32"></a>

#### Qualify the SQL Server source (MS-30, MS-31, MS-32)

**Kind:** Qualification. **Priority:** High. **Effort:** Large. **USER-DEFERRED.**

No case has run against a real SQL Server ([CW-78](#cw-78)); an owner deferred live qualification. The live fixture is kept compiling and current: it runs against an explicitly approved isolated database (`DRASI_MSSQL_TEST_MODE=external`) or an owned container (`DRASI_MSSQL_TEST_MODE=podman`, which runs under amd64 emulation on arm64 Macs).

**What remains:** run the Host and Server real cases; port the useful cases of the legacy integration suite (`components/legacy/sources/mssql/tests/integration_test.rs`, [CW-41](#cw-41)); the SDK conformance kit through the loaded library; live tests for column types, split updates ([MS-15](#ms-15)), commit times across a DST change, least privilege, orphan markers, reconnection, backlog performance, retention-gap and binding-change errors; check element labels match the legacy `normalize_table_label` output.

**Evidence:** `drasi-core/components/host-sdk/tests/fixtures/mssql/README.md`; `drasi-core/components/host-sdk/tests/mssql_components/main.rs:670-690` (ignored); `drasi-core/components/sources/mssql/DESIGN.md:15-22`.

**Done when:** these pass in a named CI job against a real server.

<a id="plugin-source-sqlite"></a>

### SQLite source

`drasi-core/components/sources/sqlite` (engine in `drasi-core/components/sqlite-common/src/capture`; the static in-process wrapper `drasi_source_sqlite::native` was removed). Production-ready: four factories that own the database connection (REST or Rust handle writes, hook-based capture, optional journal) with source/bootstrap coordination, real Pause, a two-phase stop, erase of journal tables, managed updates, published defaults, `initSql` and an authenticated `/api/sql`, and a hardened REST API; behaviour is in its [DESIGN.md](../../components/sources/sqlite/DESIGN.md) and [CONFIGURATION.md](../../components/sources/sqlite/CONFIGURATION.md). The items below remain.

<a id="sq-05"></a>

#### Report `path: null` with the in-memory message (SQ-05)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

The SQL and DDL access decision is implemented (`initSql`, `/api/sql`, and refusal of an in-memory loaded source without either). A literal `path: null` is still refused by the Host's field type check before the plugin sees it, so the user gets a type error instead of the plugin's in-memory guidance.

**What remains:** accept `null` for `path` in the published schema so the plugin's message applies, or document the type error.

**Evidence:** `drasi-core/components/sources/sqlite/DESIGN.md:160-169`; `drasi-core/components/host-sdk/tests/sqlite_components/components.rs:1244-1251`.

**Done when:** `path: null` produces the same refusal as an absent `path`, or the difference is documented.

<a id="sq-08"></a>

#### Rate-limit the SQLite REST API (SQ-08)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small to medium.

The REST listener has bearer authentication, TLS, body and time limits and paging, but no request rate or connection limit.

**What remains:** rate and connection limits, preferably from the shared network runtime ([plugin-source-network](#plugin-source-network)).

**Evidence:** `drasi-core/components/sources/sqlite/DESIGN.md:362-370` (Known limitations).

**Done when:** a test shows excess requests refused with `429` and connections bounded.

<a id="sq-09"></a>
<a id="sq-12"></a>

#### Emit SQLite metrics (SQ-09, SQ-12, Source X-07)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

Readiness is reported through the `ControlSender`, but counters (commits, rollbacks, journal depth, REST requests) are not exported; it does not use the SDK metric facility yet.

**What remains:** emit those counters once [Source X-07](#source-x-07) and [CW-26](#cw-26) provide the facility.

**Evidence:** `drasi-core/components/sources/sqlite/DESIGN.md:344-351`.

**Done when:** counters are emitted under test.

<a id="sq-30"></a>
<a id="sq-31"></a>

#### Qualify the SQLite source (SQ-30, SQ-31)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Medium.

The linked plugin runs the SDK conformance kit on both Tokio flavours, and tests cover the stop scenario, Drain and Abort, Pause, erase twice, `initSql`, `/api/sql` authentication, REST limits and paging, and token rotation.

**What remains:** the conformance kit through the loaded library; cold reconstruction with undrained persistent input-pipe frames (not a qualified guarantee today); the journal in the [CW-14](#cw-14) crash matrix; the [CW-82](#cw-82) mixed pipeline.

**Evidence:** `drasi-core/components/sources/sqlite/src/tests.rs`; `drasi-core/components/sources/sqlite/DESIGN.md:362-370`.

**Done when:** these run in a named CI job ([CW-85](#cw-85)).

<a id="sq-32"></a>

#### Read late snapshots without pausing the SQLite source (SQ-32)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

A late subscriber's snapshot, taken while a journal source runs, is one read transaction on the source worker's connection, because the journal modes hold an exclusive file lock (`locking_mode=EXCLUSIVE`). While it reads, writes wait and journaled changes not yet sent wait too. `maxTransactionDurationMs` (default 30 s) and how fast the subscriber consumes the snapshot bound the pause. Catch-up reads do not pause the source: they read the journal a page at a time between the worker's other work.

**What remains:** decide whether to keep the pause or give up the exclusive lock, for example with WAL and shared locking plus another way to keep external writers out.

**Evidence:** `drasi-core/components/sqlite-common/src/capture/snapshot.rs`; `drasi-core/components/sqlite-common/src/capture/worker.rs`.

**Done when:** a late subscriber's snapshot no longer pauses the live stream, or the pause is documented as a supported limit in the SQLite source guide.

<a id="plugin-source-network"></a>
<a id="cw-100"></a>

### Shared network source runtime

`drasi-core/components/network-common` (`SourceRuntime`/`Ingress`, shared by the HTTP and gRPC sources). Pause gating of data admission (producer metadata stays available, also from the host while the source is parked), StopMode-aware stop (Drain lets in-flight durable commits finish and answers them; Abort interrupts them as uncertain), back-pressured durable admission (`HostAdmission::admit_wait`, with the committed prefix of a non-atomic batch always reported), authentication, TLS, rate, connection and handshake limits, managed updates and server-sequenced durable admission are implemented; the items below remain.

<a id="net-08"></a>
<a id="source-d-12"></a>

#### Erase host-owned durable admission state on removal (NET-08, Source D-12)

**Kind:** Investigation. **Priority:** Medium. **Effort:** Small to medium.

A durable HTTP or gRPC source writes through a host-owned QoS channel: a producer registry entry named by the source's component UUID, plus journal records. Both sources declare `erases_owned_state` with a no-op erase because they own nothing themselves, so this state disappears on removal only if the Host deletes it. No Host code that deletes a removed source's producer registration or journal was found.

**What remains:**

- Confirm whether removing a durable HTTP or gRPC source with `StateIntent::Erase` deletes its producer registration and journal records.
- If not, add Host-side erasure owned by the Host (the plugin cannot reach it), make it idempotent, and test it through the loaded library.
- Apply the same answer to the bridge source's durable journal ([BR-03](#br-03)).

**Example:** add a durable HTTP source, post events, remove it with erase, then add a new source with the same UUID. If the old producer entry survives, `producer_status` resumes from the old head instead of zero.

**Evidence:** `drasi-core/components/network-common/src/durable.rs:221` (implicit producer named by the source UUID); `drasi-core/lib/src/graph/pipe/qos/admission.rs:347` (`retire_producer` exists, but no dispose path calls it for a removed source); [CW-98](#cw-98) for the `erases_owned_state` rule.

**Done when:** a loaded-library test removes a durable HTTP and a durable gRPC source with erase and shows no producer entry or journal record remains, and a second erase succeeds.

<a id="net-10"></a>

#### Bound the nesting depth of network input (NET-10)

**Kind:** Issue. **Priority:** High (an over-deep body can overflow a plugin thread's stack and abort the process). **Effort:** Medium.

Request size is capped (`maxMessageBytes`, Content-Length pre-check, 413), but nesting depth is not. A small body with deep nesting therefore passes the size check and is then converted and dropped recursively.

**What remains:**

- XML webhook bodies and HTTP bootstrap responses: add a depth limit to the shared explicit-stack parser (`http-common/src/content.rs`); it currently pushes one frame per element with no bound.
- JSON and YAML webhook bodies and standard HTTP routes: set and document an explicit depth limit instead of relying on library defaults.
- gRPC: nested protobuf `Struct`/`ListValue` properties are converted to JSON text by a recursive function with no depth check; bound it explicitly instead of relying on `prost`'s decode limit.
- Reject over-deep input with a 400/`INVALID_ARGUMENT` for that request only, and test each format.

**Example:** a 1 MiB XML webhook body of about 150,000 nested `<a>` elements is under a `maxMessageBytes` of 2 MiB, parses without error, then recurses once per level while being converted and dropped.

**Evidence:** `drasi-core/components/http-common/src/content.rs` (`xml_to_json`); `drasi-core/components/network-common/src/wire.rs:196-222`. Unverified: the effective JSON/YAML (`serde_json`/`serde_yaml`, 128) and protobuf (`prost`, 100) defaults. The general decoder audit (contracts, codecs, MessagePack, safe drop) stays in [CW-19](#cw-19).

**Done when:** each HTTP and gRPC input format has a documented depth limit, and a test per format shows over-deep input fails that request without affecting the source.

<a id="net-11"></a>

#### Add an optional total in-flight byte budget (NET-11)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small to medium.

Memory held by queued input is bounded only by `ingressCapacity × maxMessageBytes` per source. With large messages that product can be far larger than an operator expects, and there is no single cap across concurrent requests.

**What remains:** add an optional per-source byte budget for admitted but not yet delivered input, reject with 503/`RESOURCE_EXHAUSTED` when it is full, and document it in both sources' `CONFIGURATION.md`. The cross-component memory work is [CW-29](#cw-29).

**Example:** `ingressCapacity: 1024` with `maxMessageBytes: 16777216` allows up to 16 GiB queued; `maxInFlightBytes: 268435456` would cap it at 256 MiB.

**Evidence:** `drasi-core/components/network-common/src/config.rs` (no total-bytes field); `drasi-core/components/sources/http/CONFIGURATION.md`.

**Done when:** the budget is configurable, enforced across concurrent requests, tested, and documented.

<a id="net-06"></a>
<a id="net-12"></a>

#### Measure and, if needed, parallelize admission throughput (NET-06, NET-12)

**Kind:** Investigation. **Priority:** Medium. **Effort:** Medium.

Both admission paths serialize requests per source. Volatile admission holds the sequence lock while it reserves queue space for every event in a batch, so one slow batch blocks all other requests. Implicit durable admission commits one request at a time per source, so durable throughput is limited to one journal commit round trip at a time.

**What remains:** benchmark both paths with concurrent clients; if the lock is the limit, reserve capacity before taking the sequence lock (volatile) and pipeline consecutive durable sequences while keeping their order and at-least-once semantics.

**Example:** 32 clients posting single events to a durable HTTP source complete at the rate of one commit at a time, regardless of journal or CPU headroom.

**Evidence:** `drasi-core/components/network-common/src/ingress.rs:358-362`; `drasi-core/components/network-common/src/durable.rs:220-221`.

**Done when:** measured throughput for both paths is recorded, and either the serialization is removed with order-preservation tests or the measurement shows it is not the bottleneck.

<a id="net-07"></a>
<a id="net-14"></a>

#### Report readiness and recovery and publish ingress metrics (NET-07, NET-14)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

Listener death is already reported: the listener task catches a panic or error, cancels the activation, reports the failure to the graph through `report_failure` in durable mode, and makes `next()` return the error in volatile mode. What is missing is readiness and recovery reporting, because both factories drop the `ControlSender`, and metrics, so operators cannot see request rates, rejections or queue pressure.

**What remains:**

- Keep the `ControlSender` and report readiness (listener bound) and recovery through it.
- Publish metrics using the shared names from [CW-26](#cw-26): requests, admitted events, rejections by kind (auth, rate limit, size, paused), rate-limited clients, queue occupancy and durable commit latency.
- Check that `diag!` records from the listener tasks carry the component scope, so they reach the component's log endpoint ([CW-24](#cw-24)).

**Example:** a host cannot tell when a volatile HTTP source's listener is bound and accepting, other than by probing the port.

**Evidence:** `drasi-core/components/sources/http/src/lib.rs:109` and `drasi-core/components/sources/grpc/src/lib.rs:112` (`_control`); `drasi-core/components/network-common/src/ingress.rs` (`SourceRuntime::start`, failure reporting); `drasi-core/components/network-common/src/lib.rs` (`diag!`).

**Done when:** readiness and recovery appear in component status, and the metric set is emitted and documented for both sources.

<a id="plugin-source-http"></a>

### HTTP source

`drasi-core/components/sources/http` (`drasi.network/http-source`, dynamic and Rust hosting). Lifecycle, management, authentication, TLS, schema publication and transparent durability are implemented, with [DESIGN.md](../../components/sources/http/DESIGN.md) and [CONFIGURATION.md](../../components/sources/http/CONFIGURATION.md); webhook signature hardening, schema publication details and test ports remain.

<a id="ht-04"></a>

#### Harden webhook signatures (HT-04)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

Webhook secrets are secret references (`2821cbf0`, [CW-128](#cw-128)): the source publishes the nested `webhooks.routes[].auth` schema with `signature.secret` and `bearer.token` as secret members, and the Host resolves them; the old `secretEnv` and `tokenEnv` keys are refused. The checks run in `network-common`'s `Authenticator` (`RequestSignature`). Signatures still have no replay protection, and HMAC-SHA1 cannot be refused.

**What remains:**

- Add an optional timestamp-tolerance check for signed requests, so a captured request cannot be replayed later.
- Add an option to refuse `hmac-sha1` signatures.

**Example:** a captured signed request is accepted again whenever it is re-sent, even when the sender adds a signed timestamp header (as Slack and Stripe do), and an operator cannot forbid routes that use the weaker `hmac-sha1`.

**Evidence:** `drasi-core/components/network-common/src/security.rs` (`RequestSignature::verify`, `SignatureAlgorithm`); `drasi-core/components/sources/http/src/config/webhook.rs:186` (`SignatureAlgorithm`); `drasi-core/components/sources/http/src/webhook.rs`.

**Done when:** replay tolerance and SHA-1 refusal are configurable and tested, and `CONFIGURATION.md` documents them.

<a id="ht-08"></a>

#### Publish the webhook schema and the bound listener address (HT-08)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

The factory schema publishes `webhooks` with its `errorBehavior`, `routes[]` and each route's `path`, `methods`, `auth` (with secret members) and `errorBehavior`, but `cors` and each route's `mappings` are still opaque, so tools cannot validate or render them. A listener configured with `port: 0` reports its chosen port only in an `Info` log line, which a loaded plugin drops because `diag!` forwards only warnings and errors to stderr.

**What remains:** publish the nested `cors` and `mappings` schemas; expose the bound address through health or status so a caller of a loaded library can discover it.

**Example:** a test harness starts the loaded HTTP source with `"port": 0` and has no way to learn which port to post to.

**Evidence:** `drasi-core/components/sources/http/src/config.rs:118`; `drasi-core/components/network-common/src/ingress.rs:572-574,645-651`; `drasi-core/components/network-common/src/lib.rs:44-53`.

**Done when:** the factory schema describes every webhook field, and the bound address is available outside the process log.

<a id="ht-09"></a>
<a id="ht-30"></a>

#### Port the webhook test suites and cover the remaining paths (HT-09, HT-30)

**Kind:** Qualification. **Priority:** Low. **Effort:** Medium.

The legacy HTTP source's webhook end-to-end and integration suites were removed with it. The webhook handler and the durable HTTP adapter have no unit tests of their own. Loaded-library tests now cover durable webhooks across a restart with explicit-session retry deduplication, durable pause (metadata answered, data refused without commit, sequence resumed), graceful stop with in-flight commits, and back-pressure; the volatile refusal of session headers has a crate test.

**What remains:**

- Port the useful cases of the legacy `webhook_integration.rs` (`components/legacy/sources/http/tests/`) and webhook end-to-end suite to the plugin.
- Add unit tests for each `errorBehavior` in `webhook.rs` and for the `durable_http.rs` error-to-status mapping.
- Test `effectiveFrom` being required for explicit-session webhook requests.
- Add a CORS preflight test on the fallback (unmatched) route; the existing preflight test covers a configured webhook route.
- Loaded-library conformance and rejection-has-no-graph-effect coverage are in [CW-41](#cw-41).

**Example:** a webhook configured with `errorBehavior: "accept_and_log"` that receives an unmappable body should return 200 and emit nothing; no test asserts this.

**Evidence:** `drasi-core/components/sources/http/src/webhook.rs`, `durable_http.rs` (no tests); `drasi-core/components/host-sdk/tests/network_loopback/http_family.rs:124` (`webhooks_reuse_auth_mapping_timestamps_content_types_and_cors`).

**Done when:** the ported suites and new unit tests pass against the source in CI.

<a id="plugin-source-grpc"></a>

### gRPC source

`drasi-core/components/sources/grpc` (`drasi.network/grpc-source`, dynamic and Rust hosting). Lifecycle, management, authentication, TLS, stream limits and transparent durability are implemented, with [DESIGN.md](../../components/sources/grpc/DESIGN.md) and [CONFIGURATION.md](../../components/sources/grpc/CONFIGURATION.md); health probing and test coverage remain.

<a id="gr-06"></a>
<a id="gr-08"></a>

#### Decide how health probes authenticate (GR-06, GR-08)

**Kind:** Decision. **Priority:** Low. **Effort:** Small.

The source's own `HealthCheck` RPC sits behind the same bearer-token interceptor as data RPCs, unlike HTTP `/health`, so an unauthenticated liveness probe fails when a token is set. There is also no standard `grpc.health.v1` service, which Kubernetes and most gRPC tooling expect.

**What remains:** decide whether `HealthCheck` bypasses the token; decide whether to add `grpc.health.v1` (requires approving the `tonic-health` dependency); implement and document the result.

**Example:** a Kubernetes `grpc` liveness probe against a source with `authToken` set fails, because it calls `grpc.health.v1.Health/Check`, which does not exist, and cannot send a bearer token.

**Evidence:** `drasi-core/components/sources/grpc/src/component.rs:439-466,520-521`; `drasi-core/components/sources/grpc/src/tests.rs:277-281`.

**Done when:** the decision is documented in `CONFIGURATION.md` and a test probes health without credentials if that is the chosen behaviour.

<a id="gr-07"></a>
<a id="gr-30"></a>

#### Complete gRPC input and durable-mapping tests (GR-30, GR-07)

**Kind:** Qualification. **Priority:** Low. **Effort:** Medium.

Malformed, oversize and deeply nested `Struct` input is not tested, and the mapping from durable admission errors to gRPC status codes has no tests, so a change to either could silently alter what clients see.

**What remains:**

- Tests for malformed, oversize and deeply nested `Struct` input (depth limit in [NET-10](#net-10)).
- A table test for the `durable_grpc` admission-error to status-code mapping.
- The gRPC source in the [CW-36](#cw-36) completion profile; loaded-library conformance is in [CW-41](#cw-41).
- Cleanup: deduplicate the unary admission handlers; optionally add throttled stream progress for legacy clients.

**Example:** a durable `Busy` must reach the client as `UNAVAILABLE` (retryable), not `INTERNAL`; nothing asserts this.

**Evidence:** `drasi-core/components/sources/grpc/src/durable_grpc.rs:91-260` (no tests); `drasi-core/components/network-common/src/wire.rs:196-222`.

**Done when:** the input and error-mapping tests pass and gRPC is in the CW-36 profile.

<a id="plugin-source-bridge"></a>

### Bridge source

`drasi-core/components/sources/bridge` (`drasi.bridge/source`) with `bridge-common`. A plugin-SDK source (`PluginSource`, `source_admission`) exported by its own library and linked statically by `instance-host`; TLS comes from its `tls` configuration and seal/drain are served on the link's control lane. It has no `DESIGN.md` or `CONFIGURATION.md`. Its hostile-input codec limits, mTLS leaf pinning, bounded queues and owned workers are in place; lifecycle, observability, hosting and documentation work remains. Reaction-side bridge work is in the bridge reaction section (BS-NN).

<a id="br-02"></a>
<a id="br-09"></a>

#### Honour StopMode, start context and admission readiness (BR-02, BR-09)

**Kind:** Issue. **Priority:** High. **Effort:** Medium.

Stop ignores the requested `StopMode` and the context deadline: it cancels the receiver and joins workers with the link's own timeout. Cancellation drops a data connection mid-commit, which can fence a durable channel. Start ignores cancellation and its deadline and does not wait for the admission mailbox to become active, which `lib/AGENTS.md` requires.

**What remains:**

- Drain: finish the in-flight frame's admit and receipt within `ctx.deadline()`; Abort: keep the current prompt cancel. On timeout keep ownership so stop can be retried.
- Start: observe `ctx.cancellation()`/`ctx.deadline()` across every await, and `wait_active` on the admission mailbox before reporting ready.
- Durable mode: wait for admission capacity (`admit_wait`) instead of failing fast with `Busy`. The sender's jittered backoff is done ([BS-01](#bs-01)).

**Example:** stopping a durable source while a frame is being committed drops the connection; the next start finds the journal fenced.

**Evidence:** `drasi-core/components/sources/bridge/src/component.rs:133-259`; `drasi-core/components/bridge-common/src/receiver.rs:888-904,553-556`; `drasi-core/lib/AGENTS.md:75`.

**Done when:** tests show Drain completes an in-flight frame without fencing the journal, Abort cancels promptly, a cancelled start leaves nothing running, and start waits for mailbox readiness.

<a id="br-03"></a>

#### Make erase and re-creation of a durable link work (BR-03)

**Kind:** Issue. **Priority:** High. **Effort:** Medium.

Every removal erases: the source completes `Erase` as a no-op, and the graph erases the admission journal when it owns the channel resource. Its durable journal holds one producer keyed by the link contract fingerprint, so a re-created link with a different contract fails with "receiver journal is already bound to another bridge contract", and the refusal is a prose error.

**What remains:** either own the journal and erase the producer idempotently on `Erase`, or document that reprovisioning needs a fresh journal; replace the prose refusal with a typed error. Align with Host erasure of admission state ([NET-08](#net-08)), the erasing-disposal rule in [CW-98](#cw-98) and the bridge reaction erase (BS-04).

**Example:** remove a durable link with erase, change `limits.timeout_ms`, and re-add it against the same journal: start fails with the "already bound" error.

**Evidence:** `drasi-core/components/sources/bridge/src/component.rs:265-274`; `drasi-core/components/bridge-common/src/receiver.rs:293-302,350-364`.

**Done when:** erase removes the link's producer state idempotently (or the documented refusal rule applies), a re-created link starts cleanly, and an erase-twice test passes.

<a id="br-04"></a>

#### Log bridge failures and surface link status (BR-04)

**Kind:** Issue. **Priority:** High. **Effort:** Medium.

The bridge source logs nothing. Accept and handshake failures are swallowed and retried every 10 ms, so a persistent error such as `EMFILE` spins at about 100 Hz with no trace, and `LinkStatus` is not visible outside the process.

**What remains:** structured, rate-limited logs for accept and handshake failures, generation changes, `Busy`, `AcceptanceUnknown` and worker exits; back off on repeated accept errors; surface `LinkStatus` through graph diagnostics or component status.

**Example:** a receiver that has run out of file descriptors shows as running, logs nothing, and uses a CPU core retrying `accept`.

**Evidence:** `drasi-core/components/bridge-common/src/receiver.rs:871-904`.

**Done when:** each listed event produces a log record, accept errors back off, and link status is readable through the Host.

<a id="br-07"></a>
<a id="br-08"></a>

#### Separate local settings from the link contract and publish a full schema (BR-07, BR-08)

**Kind:** Issue. **Priority:** Medium. **Effort:** Medium.

Every limit, including local settings such as `timeout_ms`, `retry_*` and `queue_capacity`, is part of the link contract fingerprint, and peers must match it exactly. Tuning a local timeout therefore breaks the link. The factory schema lists field names only, with no descriptions, defaults or enum constraints; `delivery` and `profile` use different casing; the source has no management or update planning; and `receiver_endpoint` duplicates the graph-assigned component ID.

**What remains:**

- Split `Limits` into wire-contract fields and local settings; local settings become InPlace or Restart updates, contract changes Recreate (refused when the peer would diverge). Shared with BS-05/BS-12.
- Implement `Factory::assess` and `specification_from_config`; publish a full nested schema with descriptions, defaults and enum constraints, and make `delivery`/`profile` casing consistent.
- Remove `receiver_endpoint` and use the graph-assigned ID.

**Example:** raising the receiver's `limits.timeout_ms` from 5,000 to 10,000 makes the sender's Hello fail with "bridge protocol, identities, schema, namespace or delivery contract differs".

**Evidence:** `drasi-core/components/bridge-common/src/config.rs:168-181,372,385-410`; `drasi-core/components/bridge-common/src/definition.rs:18-52`; `drasi-core/components/bridge-common/src/config.rs:21,34`.

**Done when:** changing a local setting keeps the link up, the assess matrix covers every field, and the published schema is complete.

<a id="br-10"></a>
<a id="br-11"></a>
<a id="br-12"></a>

#### Harden bridge code, connections and TLS (BR-10, BR-11, BR-12)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

**Cleanup pass (done):** Wave K takes the first bullet (`expect`, causes, worker roles, constants, drain waits). Keepalive, control slots and TLS stay here.

Lifecycle paths can panic on `expect`, errors lose their cause through `to_string()`, worker roles are selected by array index, and drain waiting polls every 5 ms. Connections have no keepalive or post-hello idle timeout, two observer clients can occupy both control slots and lock out the sender's Hello, and the TLS handshake runs inside the serial accept loop.

**What remains:**

- Remove `expect` from lifecycle paths; keep causes (`with_cause`) instead of re-wrapping `to_string()`; name worker roles and magic constants; make `wait_drained` event-driven.
- TCP keepalive and an idle timeout after hello; per-role control slots; TLS handshake outside the serial accept.
- TLS: allow multiple pins for rotation, optional PEM and a reload path. Protocol: document an upgrade path or negotiate versions; consider windowed frames to lift the stop-and-wait throughput limit (shared with BS-21).

**Example:** two monitoring clients connected to the control port prevent the sender from reconnecting after a restart.

**Evidence:** `drasi-core/components/bridge-common/src/receiver.rs:296,301,373,519-529,584,614,624,878`; `drasi-core/components/bridge-common/src/config.rs:227,333,399`; `drasi-core/components/sources/bridge/src/component.rs:207,215`; `drasi-core/components/bridge-common/src/boundary.rs:117-126`.

**Done when:** no `expect` remains on lifecycle paths, the control-slot lockout has a test, and pin rotation is supported.

<a id="br-30"></a>

#### Add bridge source lifecycle tests (BR-30)

**Kind:** Qualification. **Priority:** High. **Effort:** Medium.

The bridge source crate has no tests; `bridge-common/tests` covers the protocol and link but not the source's lifecycle hooks.

**What remains:** tests for restart on the same object, pause/resume, erase retry, stop timeout and retry, negative factory validation, accept-error resilience and protocol-version mismatch. Run the SDK conformance kit. Prepared-peer partition tests are in [CW-91](#cw-91).

**Example:** `stop` → `start` on the same `BridgeSource` object, then a sender reconnect, is not tested.

**Evidence:** `drasi-core/components/sources/bridge/` (no `tests/`, no `#[cfg(test)]`); `drasi-core/components/bridge-common/tests/bridge/`.

**Done when:** the listed scenarios pass in CI, and the conformance kit passes on both Tokio flavours.

<a id="br-05"></a>
<a id="br-40"></a>

#### Correct and split the bridge documentation (BR-05, BR-40)

**Kind:** Documentation. **Priority:** Medium (lowered from High 13 December 2026: documentation only). **Effort:** Small to medium.

The shared README states wire version 1 although the protocol is version 2, and its configuration example uses `"to-analysis"`/`"from-plant"` as endpoint IDs, which are not valid component UUIDs. One 446-line README covers both endpoints, and the source has no `DESIGN.md` or `CONFIGURATION.md`.

**What remains:** fix the version text and the endpoint examples; split the README into a source `DESIGN.md` (topology, v2 state machine, generations and sessions, receipts, cuts, durability ownership, TLS, failure semantics) and `CONFIGURATION.md` (every field, contract versus local, resources, update matrix, journal provisioning, erase), following `components/sources/STANDARD.md`; add rustdoc.

**Example:** copying the README example fails validation because `receiver_endpoint` must be a UUID.

**Evidence:** `drasi-core/components/bridge-common/README.md:26-27,36-40`; `drasi-core/components/bridge-common/src/protocol.rs:16`; `drasi-core/core-types/src/component_identity.rs:33,51-52`.

**Done when:** both documents exist, match the code, and the README examples validate.

<a id="plugin-source-counter-mock"></a>

### Counter and mock sources

`drasi-core/components/sources/counter` (`drasi.standard/counter`, dynamic and Rust hosting) is the minimal reference source plugin authors copy; it has management and `configuration_details` but known management bugs, three tests and no `DESIGN.md`/`CONFIGURATION.md`. The mock source `drasi-core/components/sources/mock` (`drasi.standard/mock` with `drasi.standard/mock-bootstrap`) replaces the legacy mock source ([MK-01](#mk-01)).

<a id="ct-03"></a>
<a id="ct-04"></a>
<a id="ct-08"></a>

#### Fix counter management (CT-03, CT-04, CT-08)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

Plugin authors copy counter's management code, so its bugs spread. `apply` refuses a stopped or never-started object, mismatches are reported as `Failed` rather than `Refused`, and assessment calls `Instant::now()`, so it is not a pure function of the configuration.

**What remains:**

- Allow `apply` on a stopped object; return `ApplyError::Refused` for plan, identity or configuration mismatch.
- Replace the `Instant::now()` check with a fixed `intervalMs` maximum published in the schema.
- Make `count` increases and `paused` InPlace updates; turn control kinds and the annotation key into `pub const`s; remove `expect` from metadata; add rustdoc.

**Example:** applying an `intervalMs` change to a counter after `stop` fails with "counter update requires an activated instance".

**Evidence:** `drasi-core/components/sources/counter/src/component.rs:75-80,94-97,182-196,245,266-267`; `drasi-core/components/sources/counter/src/lib.rs:48,53`.

**Done when:** apply works on a stopped object, refusals are typed, assessment is pure, and tests cover each case.

<a id="ct-05"></a>
<a id="ct-09"></a>

#### Make the counter interval drift-free and document its pause controls (CT-05, CT-09)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

Each `next()` sleeps the full interval after any time spent waiting, so emission drifts. Counter has two pause concepts (host Pause and the `drasi.counter.pause` control) that are not explained together, and if the control channel closes while paused, `next()` fails with a channel error.

**What remains:** use `tokio::time::interval` with `MissedTickBehavior::Delay`; document both pause concepts; handle a dropped control channel while paused; optionally set `effective_from` to wall-clock milliseconds instead of the sequence number. Unverified: whether a long interval delays host Pause or Stop.

**Example:** with `intervalMs: 1000` and a slow subscriber, events arrive more than one second apart and the gap accumulates.

**Evidence:** `drasi-core/components/sources/counter/src/component.rs:209-214,234`.

**Done when:** a paused-time test shows no drift, a dropped control channel is handled, and the README or `DESIGN.md` explains both pause concepts.

<a id="ct-07"></a>

#### Publish the counter's data schema (CT-07)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Small.

Counter publishes no `source_schema_reader`, so it does not demonstrate schema publication to plugin authors, whereas the mock source publishes one.

**What remains:** add a static schema reader returning `Counter { value: Integer }`.

**Example:** schema discovery on a graph with a counter source returns no labels.

**Evidence:** `drasi-core/components/sources/counter/src/lib.rs:33-82` (no schema reader).

**Done when:** the schema reader exists and a test checks its output.

<a id="ct-06"></a>

#### Test the counter fully (CT-06)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Small to medium.

Counter has three tests, all about updates, although it is the reference implementation.

**What remains:** tests for configuration validation (overflow, unknown field, defaults), the control handler (unknown kind, non-null payload), sequence monotonicity, timing with paused Tokio time, apply on a stopped object, erase, and the SDK conformance kit.

**Example:** `{"stream":"s","start":9223372036854775807,"count":2}` must be rejected for overflow; no test asserts it.

**Evidence:** `drasi-core/components/sources/counter/src/component/tests.rs:59-160`.

**Done when:** the listed tests and the conformance kit pass on both Tokio flavours.

<a id="ct-40"></a>

#### Write the counter design and configuration documents (CT-40)

**Kind:** Documentation. **Priority:** Medium (lowered from High 13 December 2026: documentation only). **Effort:** Small.

Counter has only a short README, so authors copying it have no explanation of its emission model, sequencing or update rules.

**What remains:** a `DESIGN.md` (purpose, emission model, sequencing, pause concepts, volatility, patterns to copy) and a `CONFIGURATION.md` (fields, defaults, ranges, controls, update matrix, erase), following `components/sources/STANDARD.md`.

**Example:** the README does not say which configuration changes apply in place.

**Evidence:** `drasi-core/components/sources/counter/README.md`; `drasi-core/components/sources/STANDARD.md`.

**Done when:** both documents exist and match the code.

## Reactions

Each reaction has its own section, followed by the reactions that have no plugin
yet. Work shared by every plugin is under
[Plugins: shared work](#plugins-shared-work).

<a id="plugin-reaction-network-runtime"></a>
<a id="cw-101"></a>

### Shared network reaction runtime

`drasi-core/components/network-common` (reaction features). It
supplies the HTTP, gRPC and SSE reactions with the retry policy (jitter,
`Retry-After`, `retryBudgetMs`), `x-drasi-delivery-id`, the failure policy,
log sanitising and the shared listener. The remaining work is a misleading
secret example, duplicated helpers, metrics and loaded-library tests.

<a id="ni-01"></a>

#### Fix and test object-valued secret fields (NI-01)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

HTTP `secretHeaders` and gRPC `secretMetadata` are maps whose values are
secret (`config::Field::map` with a secret item). Each value may be a secret
reference, as the HTTP documentation shows, or the whole map may be one
`secret-json:NAME` reference that resolves to an object of strings; literal
values and environment references are refused. Resolution of both forms is
tested in `host-sdk/tests/configuration_references.rs`, but neither reaction has a
test of the header it sends.

**What remains:**

- Add a test for each reaction that resolves its map from secret references and
  checks that the values are sent and never logged.

**Example:** `"secretHeaders": {"x-api-key": <secret reference>}` and
`"secretHeaders": <reference to secret-json:API_HEADERS>` (where the secret
holds `{"x-api-key":"..."}`) both resolve; `"secretHeaders": {"x-api-key":
"literal"}` is refused because the value is secret.

**Evidence:** `drasi-core/components/reactions/http/CONFIGURATION.md:87`,
`drasi-core/components/reactions/http/src/config.rs:141`,
`drasi-core/components/reactions/grpc/src/config.rs:163`,
`drasi-core/components/reactions/grpc/CONFIGURATION.md:48-49,73`,
`drasi-core/lib/src/graph/engine/specification.rs` (`validate_value`),
`drasi-core/components/host-sdk/tests/configuration_references.rs`,
`drasi-server/tests/native_computation_test.rs:237`.

**Done when:** an HTTP test and a gRPC test resolve the map from secret
references into sent headers and show the values are never logged.

<a id="ni-04"></a>
<a id="ns-03"></a>

#### Report reaction metrics and count skipped deliveries (NI-04, NS-03)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Medium.

Operators can see network reaction behaviour only in logs. Under
`failurePolicy: skip` a dropped change produces a warning and nothing else, so
data loss cannot be alerted on.

**What remains:** report deliveries, items, bytes, retries, skips, failures by
class, delivery latency and in-flight age for the HTTP, gRPC and SSE reactions,
plus subscriber counts for SSE, through the plugin metrics facility
([Reaction X-11](#reaction-x-11), [CW-26](#cw-26)).

**Example:** a receiver returns 400 for every change of one output under
`skip`. The pipe stays healthy and the only sign is a stream of
"deliberate delivery skip" warnings.

**Evidence:** `drasi-core/components/network-common/src/config.rs:298-318`,
`drasi-core/components/reactions/http/DESIGN.md:287-297`,
`drasi-core/components/reactions/grpc/DESIGN.md:262,278`,
`drasi-core/components/reactions/sse/DESIGN.md:237-243`.

**Done when:** each network reaction reports the listed counters, skips are
counted, and a test reads them after a retry and a skip.

<a id="ni-07"></a>
<a id="hs-30"></a>
<a id="gs-30"></a>
<a id="ss-30"></a>

#### Run the reaction conformance kit through loaded libraries (NI-07, HS-30, GS-30, SS-30)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Medium.

`ReactionConformance` runs the HTTP, gRPC, SSE and log reactions only through the
linked `plugin()` definition, so it does not check the dynamic library or both
Tokio runtime flavours, which is where ABI and runtime faults appear.

**What remains:** add a driver that loads each freshly built reaction library and
runs the same kit on current-thread and multi-thread runtimes, and run it in
CI ([CW-41](#cw-41)).

**Example:** `cargo test -p drasi-reaction-http` passes the kit, but a
library built with a mismatched exporter would only fail under the Host SDK
loader, which the kit never exercises.

**Evidence:** `drasi-core/components/plugin-sdk/src/testing.rs`,
`drasi-core/components/reactions/http/src/tests/reaction.rs:38-39`,
`drasi-core/components/reactions/grpc/src/tests.rs:312-313`,
`drasi-core/components/reactions/sse/src/tests.rs:368-369`,
`drasi-core/components/reactions/log/src/tests.rs:15`.

**Done when:** the kit passes for all four reactions through their loaded
libraries on both runtime flavours in a named CI job, with no skipped case
counted as a pass.

<a id="plugin-reaction-http"></a>

### HTTP reaction

`drasi-core/components/reactions/http` provides
`drasi.network/http-reaction` (`Handled`, configurable `successStatusCodes`) and
`drasi.network/http-delivery` (a DeliveryRunner delivery reaction confirmed by
`DeliveryBatchIdentity`); lifecycle, management, secrets, TLS and documentation
are complete. Shared work is under [Shared network reaction runtime](#plugin-reaction-network-runtime).

<a id="http-delivery-qualification"></a>

#### Qualify the delivery reaction through the Host DeliveryRunner (HS-30)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Small to medium.

The `drasi.network/http-delivery` delivery reaction is tested only by calling the
delivery reaction directly. Its central claims (only the operation in flight repeats
after a crash, and erasing removal deletes its progress) depend on the Host
DeliveryRunner and are untested.

**What remains:**

- A Host SDK test that crashes between the receiver's confirmation and the
  runner's progress commit, restarts, and checks that only the confirmed batch
  is resent with the same identity.
- A test that removing the delivery reaction with `StateIntent::Erase` deletes its
  host-owned DeliveryRunner progress, and that a second erase succeeds
  ([CW-98](#cw-98)).
- Tests for the reference receiver `HttpDeliveryEndpoint`
  (`reactions/http/src/delivery/receiver.rs`, feature `delivery-receiver`).
  Nothing in the workspace tests it; the six HTTP cases NETWORK.md used to
  describe live only in the retired
  `components/legacy/reactions/storedproc-postgres/tests/delivery/http.rs`.

**Example:** sequence: receiver confirms batch 7 → process killed → restart →
the receiver must see batch 7 once more with the same identity, and never
batch 6.

**Evidence:** `drasi-core/components/reactions/http/src/tests/delivery_reaction.rs`,
`drasi-core/components/reactions/http/DESIGN.md`,
`drasi-core/components/host-sdk/tests/network_loopback/`.

**Done when:** both tests pass through the loaded library.

<a id="plugin-reaction-grpc"></a>

### gRPC reaction

`drasi-core/components/reactions/grpc` provides
`drasi.network/grpc-reaction` (`Handled` after an exact `items_processed`
acknowledgement); lazy connection, `tonic::Code` classification, TLS/mTLS,
secrets, management and documentation are complete.

<a id="gs-08"></a>
<a id="ni-02"></a>

#### Add a destination-confirmed delivery reaction mode (GS-08, NI-02)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Medium.

The gRPC reaction can only be `Handled`: a crash after the receiver applied a
batch but before the host acknowledged the input replays the whole input. HTTP
avoids this with `drasi.network/http-delivery`; gRPC cannot, because
`ProcessResultsResponse` has no field to echo the batch identity.

**What remains:**

- Add a delivery-batch identity field to the `drasi.v1` request and
  `ProcessResultsResponse` in `grpc-common`.
- Add a delivery reaction factory (for example `drasi.network/grpc-delivery`) on the
  Host DeliveryRunner that completes only when the response echoes the exact
  `DeliveryBatchIdentity`, with explicit `retryable` classification.
- Document the receiver contract and test crash/replay as for HTTP.

**Example:** a receiver writes 500 changes, replies, and the Drasi process is
killed before acknowledgement. Today all 500 are resent; in delivery reaction mode only
the unconfirmed batch is resent with the same identity.

**Evidence:** `drasi-core/components/grpc-common/proto/reaction/drasi/v1/reaction.proto:40-64`,
`drasi-core/components/reactions/grpc/DESIGN.md:266-271`,
`drasi-core/components/reactions/http/src/delivery_reaction.rs`.

**Done when:** a gRPC delivery reaction factory exists, is documented, and passes a
crash/replay test through the loaded library.

<a id="grpc-retryinfo"></a>

#### Honour gRPC `RetryInfo`

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

The reaction reads retry hints only from `grpc-retry-pushback-ms` and
`retry-after` metadata; a receiver that sends the standard
`google.rpc.RetryInfo` status detail is retried on the default backoff.

**What remains:** decode `RetryInfo.retry_delay` from status details and feed
it to the shared retry policy ([Reaction X-05](#reaction-x-05)), capped by `retryBudgetMs`.

**Example:** a receiver returns `RESOURCE_EXHAUSTED` with `RetryInfo` of 10 s;
the reaction retries after about 100 ms.

**Evidence:** `drasi-core/components/reactions/grpc/src/transport.rs:99-131`,
`drasi-core/components/reactions/grpc/DESIGN.md:274-275`.

**Done when:** a test shows the `RetryInfo` delay is honoured.

<a id="gs-02"></a>
<a id="reaction-d-14"></a>

#### Report receiver readiness (GS-02, Reaction D-14)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

With the default lazy connection, Start succeeds while the receiver is down,
and the only signal is failing deliveries and warnings. Reactions have no status
API to report "not ready" (the SDK `ControlSender::not_ready` notifies
upstream components, not status).

**What remains:** give reactions a way to report readiness to Host status
([CW-23](#cw-23)), then report not-ready from the gRPC reaction until its channel
connects.

**Example:** `endpoint: "http://receiver:50051"` with the receiver stopped:
the reaction shows Running while every input retries.

**Evidence:** `drasi-core/components/reactions/grpc/DESIGN.md:202-204,278`,
`drasi-core/components/plugin-sdk/src/component/control.rs:200`.

**Done when:** a stopped receiver is visible as not-ready in component status
and clears when it connects.

<a id="plugin-reaction-sse"></a>

### SSE reaction

`drasi-core/components/reactions/sse` provides
`drasi.network/sse-reaction` (`Accepted`, volatile broadcast) with a real Pause
gate, deadline-bounded Stop, loopback default, authentication, CORS, TLS,
subscriber limits and documentation. Shared work is under
[Shared network reaction runtime](#plugin-reaction-network-runtime).

<a id="ss-05"></a>

#### Re-enable the live-rebind tests after CW-94 (SS-05)

**Kind:** Qualification. **Priority:** Low (deferred with CW-94).
**Effort:** Small.

Two tests that check SSE follows a live input rebind are ignored while
[CW-94](#cw-94) is deferred, so rebinding an SSE reaction's declared inputs has no
running test.

**What remains:** once CW-94 settles the rebind design, update and enable both
tests.

**Example:** `cargo test -p drasi-host-sdk --test network_loopback
sse_declared_inputs_follow_a_live_rebind` reports both as ignored.

**Evidence:** `drasi-core/components/host-sdk/tests/network_loopback/sse_tests.rs:896-911`.

**Done when:** both tests run and pass on both runtime flavours.

<a id="plugin-reaction-log"></a>

### Log reaction

`drasi-core/components/reactions/log` provides
`drasi.standard/log` with compiled templates, the `json` helper, consistent
routing, `renderFailurePolicy`, `level`/`target`/`output`, management and
documentation. Shared helper work is under
[Shared network reaction runtime](#plugin-reaction-network-runtime).

<a id="lg-30"></a>
<a id="ni-05"></a>

#### Add Host SDK real-library tests (LG-30, NI-05)

**Kind:** Qualification. **Priority:** Medium. **Effort:** Small.

The log reaction is in the Host SDK plugin package mapping
(`network_loopback/main.rs:89`), and loaded tests cover its default output
(`plugin_operator_output.rs:141`) and a crash
(`network_loopback/reaction_crash.rs:363`).

**What remains:** test the six lifecycle hooks, templates, routes and both
render-failure policies through the loaded library.

**Example:** a query → log pipeline with `output: stdout` and a template using
`{{json after}}`, checked line by line after an add, an update and a delete.

**Evidence:** `drasi-core/components/host-sdk/tests/network_loopback/main.rs:82-91`.

**Done when:** the tests run in CI through the loaded library.

<a id="plugin-reaction-capture"></a>

### Capture reaction

`drasi-core/components/reactions/capture` provides
`drasi.standard/capture`, which writes one envelope JSON frame per line and is
`Handled` after write and flush. It is the main test reaction but has no erase,
update planning, design documents or in-crate tests.

<a id="cp-01"></a>
<a id="reaction-d-11"></a>

#### Decide when the capture file is truncated (CP-01, Reaction D-11)

**Kind:** Decision. **Priority:** Medium. **Effort:** Small.

With `append: false` every Start truncates the file, so stopping and
restarting the same component (for example around an update) erases what it
captured earlier.

**What remains:** add `truncate: onCreate | onStart` (recommended default
`onCreate`), or document per-start truncation as intended; test stop/start
retention.

**Example:** capture 100 frames, Stop, Start: the file is empty.

**Evidence:** `drasi-core/components/reactions/capture/src/component.rs:100-112`,
`drasi-core/components/STANDARD-COMPONENTS.md:84-86`.

**Done when:** the chosen behaviour is configurable or documented and covered
by a stop/start test.

<a id="cp-03"></a>
<a id="lr-09"></a>

#### Port the file reaction (CP-03, LR-09)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small to medium.

The legacy `file` reaction has no plugin. It rendered templates per route and
supported `append`, `overwrite` and `perChange` write modes and a
`filenameTemplate`; capture writes only raw envelopes to one path.

**What remains:** add these to capture or as a new `drasi.standard/file` reaction
on the shared template engine (`template-common`), with documentation of each mode's
duplicate behaviour on replay.

**Example:** `{"outputPath":"/data","writeMode":"perChange","filenameTemplate":"{{after.id}}.json"}`
has no plugin equivalent.

**Evidence:** `drasi-core/components/legacy/reactions/file/src/config.rs:22-56`,
`drasi-core/components/reactions/capture/src/component.rs:18-44`.

**Done when:** every legacy file configuration has a plugin equivalent with
tests.

<a id="capture-erase-update"></a>

#### Declare erase and update boundaries

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

Capture has no `Factory::assess`, so any configuration change needs a
recreate. Its removal erases as a no-op ([CW-98](#cw-98)): it does not decide
whether the file it writes is its own.

**What remains:** decide whether erase deletes the file (it is user data, so
a no-op is likely); classify `path` and `append` changes as
Restart ([Reaction X-10](#reaction-x-10)).

**Evidence:** `drasi-core/components/reactions/capture/src/lib.rs:51`.

**Done when:** the erase decision is recorded and an assess test covers both
fields.

<a id="cp-02"></a>
<a id="cp-04"></a>

#### Harden stop and frame writing (CP-02, CP-04)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

Stop flushes without regard to `StopMode` or the deadline, a cancelled write
can leave a partial last line, the 64 MiB codec limit is an unnamed literal,
each frame is copied before writing, and the crate has no unit tests.

**What remains:** honour Abort and the deadline in the final flush; detect or
skip a partial trailing line on restart with `append: true`; name the limit;
add an optional `fsync`; write without the extra copy; add unit tests.

**Example:** a host aborts Stop during a large write, then restarts with
`append: true`; the next frame is appended to a truncated line.

**Evidence:** `drasi-core/components/reactions/capture/src/component.rs:61,113-119,132-135`,
`drasi-core/components/reactions/capture/README.md:14-16`.

**Done when:** the listed changes have unit tests.

<a id="cp-40"></a>

#### Write the capture design and configuration documents (CP-40)

**Kind:** Documentation. **Priority:** Medium (lowered from High 13 December 2026: documentation only). **Effort:** Small.

Capture has only a short README; its frame format, flush-not-fsync meaning,
truncation and erase behaviour are not documented in the standard reaction
layout.

**What remains:** add `DESIGN.md` and `CONFIGURATION.md` following
`drasi-core/components/reactions/STANDARD.md`.

**Example:** n/a (documentation).

**Evidence:** `drasi-core/components/reactions/capture/README.md`.

**Done when:** both documents exist and match the code.

<a id="plugin-reaction-profiler"></a>

### Profiler reaction

`drasi-core/components/reactions/profiler` provides
`drasi.standard/profiler`, which keeps a sample window and logs latency
statistics periodically. Its Pause, input handling, metric definitions, tests
and documentation all need work.

<a id="pf-01"></a>

#### Stop reports while paused (PF-01, CW-96)

**Kind:** Issue. **Priority:** Low. **Effort:** Small.

The report worker runs on `ActivationScope` behind a `PauseGate`, so Pause
returns once reporting has stopped, and Stop honours the deadline.

**What remains:** emit a final report on Drain, and add a test showing no
report while paused, reports after Resume and the final report on Drain.

**Example:** stopping with `Drain` discards the counts gathered since the last
report.

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs`
(`start_activation`, `stop`).

**Done when:** the test passes.

<a id="pf-02"></a>

#### Accept input that is not query output (PF-02)

**Kind:** Issue. **Priority:** High. **Effort:** Small.

The reaction declares the generic graph-change input, but `handle` calls
`QueryChangeCodec::metadata(...)?`, which returns an error for any envelope
that is not current query output. Wiring a source or continuous model directly to
the profiler fails every input and stalls the pipe.

**What remains:** skip and count envelopes without query profiling metadata
instead of failing.

**Example:** PostgreSQL source → profiler: the first input fails as a
permanent delivery failure.

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs:192-197`,
`drasi-core/components/contracts/src/wire/query_codec.rs` (`QueryChangeCodec::metadata`),
`drasi-core/components/reactions/REACTION-INPUT.md:1-8`.

**Done when:** a source-only pipeline runs through the profiler without
failures and the skips are counted.

<a id="pf-03"></a>

#### Define and correct the reported metrics (PF-03)

**Kind:** Decision. **Priority:** Medium. **Effort:** Small.

`reaction_receive_ns` and `reaction_complete_ns` are stamped back to back, so
`reaction_processing` is always about zero. `total` starts at source receive,
whereas legacy started at source send. Reports are in nanoseconds with no
standard deviation or header, unlike legacy.

**What remains:** decide the definitions (recommended: restore legacy ms,
stddev and `source_send → reaction_complete`), stamp completion after
processing, and document them. Whether to publish metrics instead of logging
is [Reaction D-13](#reaction-d-13).

**Example:** every report shows `reaction_processing: ... mean_ns=0`.

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs:45-71,197-201`,
`drasi-core/core-types/src/profiling.rs`.

**Done when:** the definitions are documented and tested against known
timestamps.

<a id="pf-04"></a>

#### Bound window memory and report outside the lock (PF-04)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

`windowSize` has no maximum and its buffer is allocated in full at create.
Each report sorts every metric while holding the mutex that `handle` needs,
so large windows delay delivery.

**What remains:** add a schema maximum and parse check, allocate lazily, and
copy the samples out before computing statistics.

**Example:** `windowSize: 100000000` allocates gigabytes at create.

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs:31-71,114`.

**Done when:** an oversized window is rejected and a test shows `handle` is
not blocked during a report.

<a id="pf-05"></a>

#### Declare erase and update boundaries (PF-05)

**Kind:** Issue. **Priority:** Low. **Effort:** Small.

The profiler has no `Factory::assess`, so changing the interval needs a
recreate. (Its removal erases as a no-op, [CW-98](#cw-98).)

**What remains:** classify `reportIntervalMs` and `windowSize` as InPlace at
Pause with a `PluginManagement` apply.

**Evidence:** `drasi-core/components/reactions/profiler/src/lib.rs:54`.

**Done when:** an assess/apply test covers both fields.

<a id="pf-30"></a>
<a id="pf-40"></a>

#### Add tests and documentation (PF-30, PF-40)

**Kind:** Qualification. **Priority:** High (release). **Effort:** Medium.

The profiler has one unit test, no Host SDK test and no design or
configuration document.

**What remains:** port the useful legacy statistics tests; add Host SDK tests
for pause gating, source-only input and reports; add `DESIGN.md` (metric
definitions, units, window) and `CONFIGURATION.md`.

**Example:** n/a.

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs:207-232`,
`drasi-core/components/reactions/REACTION-INPUT.md:127-138`.

**Done when:** the tests run in CI and both documents match the code.

<a id="reaction-d-13"></a>

#### Decide the profiler metric format (Reaction D-13)

**Kind:** Decision. **Priority:** Low.

The profiler reaction logs nanosecond count/mean/percentile strings. It is
undecided whether it should publish through the SDK metric facility instead.

**Options:** (a) keep log output; (b) publish through `plugin_metrics` with the names agreed in
[the metrics entry](#source-x-07). **Recommendation:** (b).

**Evidence:** `drasi-core/components/reactions/profiler/src/component.rs:61`.

**Done when:** the format is chosen and documented.

<a id="plugin-reaction-storedproc-shared"></a>

### Shared stored-procedure reaction support

The three stored-procedure reactions (`drasi.postgres/storedproc`,
`drasi.mysql/storedproc`, `drasi.mssql/storedproc`) are production-ready
External delivery reactions. Each procedure call commits in one destination transaction
with its row in a per-reaction progress table (format 4, identical across the
three, with a per-owner `maxStreams` limit and idempotent erase). The cursor
protocol is implemented once (`drasi-core/components/storedproc-common`)
over a per-database `Session`, with one protocol table run against an
in-memory session and live PostgreSQL and MySQL. They share: one attempt per
operation with the graph owning retries (no in-plugin retry budget); definite
commit errors classified, only a lost COMMIT reply "outcome unknown" and
resolved from the cursor; procedures that commit or roll back refused
permanently and never re-run (a `pending` mark); query resets rolling the
stream's row over (output generation in the position) instead of adding rows;
`onPermanentFailure: skip` recorded in a dead-letter table in the same
transaction as the cursor advance; `deliveryId` in every template context;
`host`, `port`, `database` and `progressTable` unsupported in place; and
secure-by-default TLS (MySQL now refuses remote plaintext like PostgreSQL).
They share one parameter-only template rule
(`drasi_template_common::ParameterTemplate`), keep one connection per activation,
honour deadlines and Drain/Abort, plan updates field by field, and publish
flat configuration with only credentials secret. Behaviour is in each reaction's `DESIGN.md` and
`CONFIGURATION.md`. Decisions Reaction D-3 (delivery reaction plus destination cursor),
Reaction D-10 (configurable, per-owner progress table) and Reaction D-15 (Entra ID
tokens) are implemented. The items below are what remains.

<a id="sp-10"></a>

#### Deliver activation credentials to delivery reactions (SP-10, Reaction X-09)

**Kind:** Issue. **Area:** Host SDK. **Priority:** High. **Effort:** Medium.

**Update (unified Host services):** a factory now declares every Host service
once (`Capabilities::services`) and the Host binds any declared combination
through one construction path, so a delivery reaction declaring
`activation_credentials` receives its `identity` resource like any reaction:
creation is sent with `activation_credentials_bound: true` and the delivery reaction
proxy's start resolves credentials through the wrapped component. What remains
below is end-to-end coverage and refresh semantics.

Before that change the Host SDK never passed activation credentials to a delivery reaction. The factory
proxy accepted an `identity` dependency only when the component was not a
delivery reaction, and every delivery reaction creation request was sent with
`activation_credentials_bound: false`. All three stored-procedure reactions
declare `HostServices::activation_credentials`, map username/password and token
credentials, and keep the last activation's credentials in memory so erase can
run after Stop (SQL Server maps a token to Tiberius `AuthMethod::aad_token`).
None of that was reachable; only a configured `password` (a secret reference)
worked.

The legacy reactions used identity providers (PostgreSQL password, token and
certificate; MySQL; SQL Server password), so the end-to-end coverage below is
what shows the plugins match them. It also covers Entra ID for SQL Server
(Reaction D-15) and the HTTP `drasi.network/http-delivery` delivery reaction.

**What remains:**

- Done: delivery reaction factories declare activation credentials and bind an
  `IdentityResource`, as plain reactions do; the delivery reaction proxy's start
  resolves them. Add an end-to-end test through a stored-procedure reaction.
- Refresh credentials on restart; decide whether a running delivery reaction reconnects
  with refreshed credentials.
- Restore the credential-rotation live tests: the MySQL identity scenario was
  reduced to asserting this gap, and the SQL Server fixture records the host's
  refusal so that it fails once the host supports it.

**Example:** an Azure SQL database with SQL authentication disabled, or a MySQL
server whose password an identity provider rotates, cannot be targeted today.

**Evidence (before the change):** the Host factory's `identity` binding
excluded consumers and `create_consumer_with_inputs` (now `create_consumer`) sent
`activation_credentials_bound: false`;
`drasi-core/components/host-sdk/tests/mssql_components/credentials.rs`;
`drasi-core/components/host-sdk/tests/mysql_components/identity.rs`.

**Done when:** a delivery reaction connects with provider-supplied credentials
through the loaded library, a test rotates them across a restart, and SQL
Server authenticates with an Entra ID token.

<a id="sp-11"></a>

#### Let the HTTP delivery reaction opt in to at-least-once delivery (SP-11)

**Kind:** Improvement. **Area:** Reactions. **Priority:** Low.
**Effort:** Small to medium.

Compatibility is declared: each plugin's pure `declare` returns an
`InstanceDeclaration`, and the graph matches the producer's output claims with
the delivery reaction's input claims when it binds the edge, recording a mismatch as a
failed edge and a terminal binding failure on the delivery reaction. The HTTP delivery
delivery reaction requires `exactlyOnceDelivery` of its inputs only, so an edge from a
producer with a volatile identity (for example an in-memory query) always
fails.

**What remains:** decide whether the HTTP delivery reaction should offer
`AtLeastOnce` too. That needs a `deliveryGuarantee` configuration field read
by its `declare` and by `DeliveryHandler::delivery_guarantee`, and
receiver-side handling of the per-run `epoch` the at-least-once identity
carries (the receiver deduplicates by delivery identity today).

**Example:** an HTTP delivery reaction behind an in-memory query: the edge is
`Failed` with `Incompatibility::ProducerOutput` on the delivery reaction node.

**Evidence:** `drasi-core/components/reactions/http/src/lib.rs`
(`HttpDeliveryReactionFactory::declare`);
`drasi-core/components/contracts/src/component/description.rs:840`
(`check_edge`).

**Done when:** the HTTP delivery reaction either supports `deliveryGuarantee:
atLeastOnce` with receiver deduplication tests, or its documentation states
that it delivers exactly once only.

<a id="sp-12"></a>

#### Extend the reaction conformance kit to delivery reactions (SP-12, Reaction X-02)

**Kind:** Qualification. **Area:** SDK, Host SDK. **Priority:** Medium.
**Effort:** Medium.

`drasi_plugin_sdk::testing::ReactionConformance` drives plain
`PluginReaction`s only. The stored-procedure reactions, and the HTTP delivery reaction,
reuse only its `assess_matrix`; their lifecycle, erase and retry behaviour is
proven by hand-written unit and live tests instead.

**What remains:** add a delivery reaction driver that runs lifecycle, erase twice,
retry-after-failure without Stop/Start, cancellation, configuration round trip
and the assess matrix through a `DeliveryRunner`, linked and through the
loaded library, on both Tokio flavours.

**Example:** a new database reaction should get the same lifecycle proof by
supplying only a destination fixture.

**Evidence:** `drasi-core/components/plugin-sdk/src/testing.rs`;
`drasi-core/components/reactions/storedproc-postgres/src/tests.rs`;
`drasi-core/components/reactions/storedproc-mysql/src/tests.rs`.

**Done when:** the kit runs for all three stored-procedure reactions and the HTTP
delivery reaction in CI.

<a id="sp-13"></a>

#### Report delivery progress through management (SP-13, Reaction X-04)

**Kind:** Improvement. **Area:** SDK, Host SDK. **Priority:** Low.
**Effort:** Small.

Operators cannot read a delivery reaction's delivered position through
management. There is no read capability for it: progress is visible only
through the delivery reaction proxy's `progress()` in tests, or by querying the
destination progress table.

**What remains:** add a read capability for delivery progress and
expose the runner ledger (and optionally the destination cursor) through it.

**Example:** an operator investigating a stalled SQL Server reaction should see
which stream and operation it last completed without querying the database.

**Evidence:** `drasi-core/components/host-sdk/src/plugins/proxy/delivery_reaction.rs:196`
(`progress`).

**Done when:** a delivery reaction's delivery progress is readable through management
for all three reactions.

<a id="sp-14"></a>

#### Document and tool destination-cursor recovery (SP-14)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

A cursor that is ahead of the host's ledger (the graph's storage restored from
an older backup) or rows from an escaped procedure commit stall the stream
with a permanent, never-skipped error ("receipt expired", "unfinished
operations", "an earlier attempt … ended the delivery transaction"). The
owner digest omits the construction scope, so two instances with the same
graph and component IDs on one database share a `maxStreams` budget and an
Erase.

**What remains:** a runbook (and optionally a management command) that resets
one stream's cursor for an owner; decide whether the owner digest includes the
construction scope (a format bump) or document that graph IDs must be
globally unique.

**Evidence:** `drasi-core/components/storedproc-common/src/cursor.rs`
(`owner`, `decide`).

**Done when:** each stalled-cursor error names its recovery and the owner
scope is decided.

<a id="reaction-x-11-storedproc"></a>

#### Add delivery metrics (Reaction X-11)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Small.

All three reactions log failures, reconnects and skips with sanitized fields, but
none reports metrics or readiness (each discards its `ControlSender`; see
[Source X-07 and Reaction X-11](#source-x-07)). An operator cannot chart retries,
skips, cursor lag or delivery latency.

**What remains:** report the shared reaction metrics (deliveries, operations,
retries by class, reconnects, failures, duration, stream count against
`maxStreams`) once [Source X-07 and Reaction X-11](#source-x-07) define them.

**Example:** a rising deadlock retry rate on one output alias should be visible
without reading logs.

**Evidence:** no metric emission in
`drasi-core/components/reactions/storedproc-*/src/` or
`drasi-core/components/mysql-common/src/storedproc/`.

**Done when:** each reaction emits the shared reaction metrics.

<a id="sp-08"></a>

#### Run the stored-procedure live suites in CI (SP-08, Reaction X-15)

**Kind:** Qualification. **Priority:** High. **Effort:** Medium.

The PostgreSQL and MySQL live tests now cover erase twice, the per-owner
stream limit, reconnect after the session is killed, recovery and retry
without Stop/Start (including through the host proxy), partial failure with
replay against a fresh ledger, Abort with rollback, large inputs and template
rejection. Each reaction crate also has a live `tests/live.rs`: the shared
protocol table (including skip, transaction control, generations and query
resets against `maxStreams`), a COMMIT whose reply is lost (a proxy), and for
PostgreSQL a commit-time deferred-constraint failure and a backend terminated
during COMMIT, for MySQL an InnoDB deadlock. They are `#[ignore]`d and need
Podman, and no CI job runs them.

**What remains:**

- Run `drasi-source-postgres --test live_transactions` (the `storedproc`
  module), `drasi-host-sdk --test mysql_components`
  (`native_mysql_storedproc_*`) and
  `drasi-reaction-storedproc-{postgres,mysql} --test live` in named CI
  jobs ([CW-85](#cw-85)).
- Add the scenarios still missing: a database container restart during a
  delivery (not only a killed session), credential rotation once
  [SP-10](#sp-10) lands, and pause during delivery.
- SQL Server is [SMS-30](#sms-30).

**Example:** restart the MySQL container during a 5,000-change input; the reaction
should finish without Stop/Start and without repeating committed operations.

**Evidence:** `drasi-core/components/sources/postgres/tests/live_transactions/storedproc.rs`;
`drasi-core/components/host-sdk/tests/mysql_components/storedproc.rs`.

**Done when:** both suites run in CI with the added scenarios.

<a id="dx-7"></a>

#### Teach database-writing reactions the mapping and delivery contract (DX-7)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Medium.

A plugin author writing a database reaction must handle full replacements,
patches, removed properties and identity-only deletes. An absent before image
is not null. The author must also choose between `Handled`, `DeliveryReactionMode::External`
and `PluginTransactionalDeliveryReaction`, which give different guarantees. The SDK
explains each part separately, but no example shows them together. Authors
copy legacy templates or assume every delete has `before.id`. The
stored-procedure reactions now implement the External profile with a destination
cursor, but they are large production crates, not a teaching example.

**What remains:**

- Add a database-writing reaction example that decodes source and query envelopes
  through `GraphChangeBatch` and handles patches and identity-only deletes.
- Use `DeliveryItem::id` as the deduplication key, not projected values or
  transport counters.
- Demonstrate the lost-commit-response case, with destination-side
  deduplication where the effect and a receipt commit together.
- Add a table to `components/reactions/STANDARD.md` stating whether each profile's
  guarantee covers an operation, a batch or a source transaction.
  `PluginTransactionalDeliveryReaction` does not enlist the vendor database.

**Example:** a reaction writes `DELETE FROM t WHERE id = $1` from `before.id`. It
fails on an identity-only delete that has no before image. The example should
use the element identity instead.

**Evidence:** `drasi-core/components/reactions/REACTION-INPUT.md:10-38,79-117`;
`drasi-core/components/reactions/STANDARD.md:23-36`;
`drasi-core/components/contracts/src/data/graph_view.rs`;
`drasi-core/components/contracts/src/wire/component_data.rs`;
`drasi-core/components/contracts/src/delivery.rs:77-87`;
`drasi-core/components/plugin-sdk/README.md:1092-1170`.

**Done when:** a tested example reaction exists that covers patch, identity-only
delete and lost-commit replay, and the guides state the scope of each
guarantee.

<a id="plugin-reaction-storedproc-postgres"></a>

### PostgreSQL stored-procedure reaction

`drasi-core/components/reactions/storedproc-postgres` (with
`drasi-core/components/postgres-common/src/storedproc.rs`).
Production-ready: see its [DESIGN.md](../../components/reactions/storedproc-postgres/DESIGN.md)
and [CONFIGURATION.md](../../components/reactions/storedproc-postgres/CONFIGURATION.md).
The shared items above apply. Its credential support waits on [SP-10](#sp-10),
its progress reporting on [SP-13](#sp-13) and its CI run on [SP-08](#sp-08).

<a id="plugin-reaction-storedproc-mysql"></a>

### MySQL stored-procedure reaction

`drasi-core/components/reactions/storedproc-mysql` (runtime in
`drasi-core/components/mysql-common/src/storedproc/`). Production-ready: see
its [DESIGN.md](../../components/reactions/storedproc-mysql/DESIGN.md)
and [CONFIGURATION.md](../../components/reactions/storedproc-mysql/CONFIGURATION.md).
The shared items above apply, including [SP-10](#sp-10).

<a id="smy-04"></a>

#### Stop requiring binlog fields for the reaction's connection (SMY-04)

**Kind:** Improvement. **Priority:** Low. **Effort:** Small.

`retry_attempts` is gone (the graph retries) and the binlog settings are no
longer exposed in the reaction configuration. The shared MySQL connection
struct still requires a `server_id` and heartbeat, so the reaction sets
placeholder values in one private place.

**What remains:** give `mysql-common`'s connection a constructor that needs no
replication settings, and use it for the reaction.

**Example:** a reader of the reaction's connection code should not see a
`server_id` that has nothing to do with the reaction.

**Evidence:** `drasi-core/components/mysql-common/src/storedproc/session.rs`.

**Done when:** the reaction builds its connection without replication fields.

<a id="plugin-reaction-storedproc-mssql"></a>

### SQL Server stored-procedure reaction

`drasi-core/components/reactions/storedproc-mssql`.
Production-ready by code review and unit tests: see its
[DESIGN.md](../../components/reactions/storedproc-mssql/DESIGN.md)
and [CONFIGURATION.md](../../components/reactions/storedproc-mssql/CONFIGURATION.md).
The shared items above apply, including [SP-10](#sp-10) (with Entra ID tokens).

<a id="sms-30"></a>

#### Qualify the SQL Server reaction live (SMS-30, Reaction X-15)

**Kind:** Qualification. **Priority:** High. **Effort:** Medium.

The reaction has 39 unit tests, including the cursor protocol through a
database-free seam, and 4 database-free host tests. Nothing has run against a
real SQL Server: live qualification is deferred by the owner
([CW-78](#cw-78)). The shared protocol it uses is qualified live on
PostgreSQL and MySQL and against the in-memory session. The live tests
compile, and the fixture's `setup.sql` and `cleanup.sql` create and grant
`<schema>.drasi_delivery_progress` and its dead-letter table (format 4).

**What remains:** once the CW-78 environment exists, run the live cases:
the shared protocol table against `TiberiusSession`, per-operation
transactions, exactly-once replay, `@@TRANCOUNT`/266 detection of a procedure
that commits or rolls back (and no re-run after an escaped commit), a skipped
operation's dead-letter row, a definite versus lost COMMIT reply, Abort
dropping the connection, erase twice, the 2,098-parameter limit, Azure
redirect handling and Entra ID tokens (after [SP-10](#sp-10)).

**Evidence:** `drasi-core/components/host-sdk/tests/mssql_components/`;
`drasi-core/components/host-sdk/tests/mssql_components/coverage/reaction_effects.rs`;
`drasi-core/components/host-sdk/tests/fixtures/mssql/README.md`.

**Done when:** the SQL Server live suite runs in CI.

<a id="plugin-reaction-bridge"></a>

### Bridge reaction

`drasi-core/components/reactions/bridge` (with
`drasi-core/components/bridge-common`) is a plugin-SDK
reaction (`PluginReaction`) exported by its own library. A durable sender keeps its
mapping in a file under `mappingDirectory`. Several items are shared with the
bridge source (Source BR-xx).

<a id="bs-02"></a><a id="bs-11"></a>

#### Honour the lifecycle context in start and stop (BS-02, BS-11, Reaction X-01)

**Kind:** Issue. **Priority:** High. **Effort:** Medium.

Start refuses while earlier state remains and shuts the state down when its
load fails (the old `failed_cleanup` flag is gone). Stop ignores its context,
so it ignores `StopMode` and the deadline. `Drain` and `Abort` behave the same, and a stop after a
partial failure is not proven idempotent. Shared with Source BR-02.

**What remains:**

- `Drain` finishes the in-flight send and receipt within the deadline.
- `Abort` cancels.
- **Unverified** after the cleanup pass: whether Start now honours its
  deadline and cancellation.
- Make stop idempotent.
- Test that a cancelled durable `handle` resumes through the receipt lane.

**Example:** `stop(Abort)` during a send should return immediately. On the next
start, the receipt lane should resolve the outcome of the abandoned send.

**Evidence:** `drasi-core/components/reactions/bridge/src/component.rs:158-195`.

**Done when:** lifecycle tests cover Drain, Abort, a cancelled start and a
repeated stop.

<a id="bs-03"></a>

#### Recover a volatile sender after a restart against a live receiver (BS-03)

**Kind:** Investigation. **Priority:** High. **Effort:** Small to medium.

On restart, a volatile sender has no mapping. A receiver that still has history
returns non-retryable `StateLost` ("sender mapping is missing but receiver
history exists"), so the link may stay dead until the receiver restarts.
Unverified against a live receiver.

**What remains:**

- Reproduce the failure.
- Define the semantics: either a fresh volatile session epoch, or a typed
  recoverable error.
- Test it.

**Example:** restart only the sending instance of a volatile bridge. Today
every send may fail with `StateLost`.

**Evidence:** `drasi-core/components/bridge-common/src/receiver.rs:401-405`;
`drasi-core/components/reactions/bridge/src/component.rs:107-134`.

**Done when:** a test restarts a volatile sender against a running receiver and
delivery resumes.

<a id="bs-04"></a>

#### Erase the durable mapping namespace (BS-04, CW-98 part)

**Kind:** Issue. **Priority:** High. **Effort:** Small.

The reaction owns a durable sender mapping but refuses `Erase`, so it cannot be
removed with erase. Shared with Source BR-03 and Source D-12.

**What remains:**

- Declare `erases_owned_state`.
- Delete the mapping namespace through its cleanup owner, idempotently.

**Example:** removing a durable bridge reaction with erase fails with "this
component does not support permanent state removal".

**Evidence:** `drasi-core/components/reactions/bridge/src/component.rs:165,217-226`.

**Done when:** erase removes the namespace, and a test runs erase twice.

<a id="bs-05"></a>

#### Keep local settings out of the wire contract (BS-05)

**Kind:** Issue. **Priority:** High. **Effort:** Small.

`limits` (timeout, attempts, delay) is part of `LinkContract` and its
fingerprint. The saved ledger refuses a changed fingerprint. Tuning a retry
delay therefore breaks a durable link. Shared with Source BR-07.

**What remains:** remove timeout, retry and queue settings from the contract
and the fingerprint.

**Example:** changing `retryDelayMs` from 50 to 100 on a durable reaction fails
start with "saved sender contract changed".

**Evidence:** `drasi-core/components/bridge-common/src/config.rs:346-373,398-400`;
`drasi-core/components/bridge-common/src/state.rs:172-177`.

**Done when:** a limits-only change restarts the reaction with its existing ledger,
and a test covers it.

<a id="bs-06"></a>

#### Log and measure bridge delivery (BS-06, Reaction X-11)

**Kind:** Issue. **Priority:** High. **Effort:** Small.

The bridge crates have no log calls. Retries, session changes, exhaustion and
seal are invisible. Shared with Source BR-04.

**What remains:**

- Trace each attempt, error code, session or generation change, exhaustion and
  seal.
- Surface egress status.

**Example:** a link that retries `StaleGeneration` should leave a log line with
the session and generation.

**Evidence:** `drasi-core/components/bridge-common/src/` has
no `log::` or `tracing::` calls;
`drasi-core/components/reactions/bridge/src/component.rs:253-317`.

**Done when:** every attempt and state change is logged without payload data,
and egress status is visible to management.

<a id="bs-07"></a>

#### Correct the bridge documentation (BS-07, Reaction X-14)

**Kind:** Documentation. **Priority:** Medium (lowered from High 13 December 2026: documentation only). **Effort:** Small.

The common README says wire version 1, but the protocol is version 2. The
retry and worker descriptions are wrong for the reaction. The reaction README is 21
lines, with no design or configuration document. Shared with Source BR-05 and
BR-40.

**What remains:**

- Fix the wire-version text, the retry description and the worker claim (true
  only for the receiver).
- Add the reaction's `DESIGN.md` and `CONFIGURATION.md`.

**Example:** a reader of `bridge-common/README.md` is told wire 1, but the
sender negotiates protocol 2.

**Evidence:** `drasi-core/components/bridge-common/README.md:24-27`;
`drasi-core/components/bridge-common/src/protocol.rs:16`;
`drasi-core/components/reactions/bridge/README.md`.

**Done when:** the docs match the code, and both reaction documents exist.

<a id="bs-12"></a>

#### Plan bridge updates and publish the full schema (BS-12, Reaction X-10)

**Kind:** Improvement. **Priority:** Medium. **Effort:** Small.

The reaction has no `assess`. Every change recreates it, even a local limit.

**What remains:**

- Apply local settings in place; recreate on contract changes.
- Publish the full configuration schema.
- Unverified: whether the configuration duplicates `sender_endpoint`. It is
  a field of two configuration structs (`bridge-common/src/config.rs:272,452`).
  Check and remove any duplicate.

**Example:** raising `timeoutMs` should apply in place.

**Evidence:** `drasi-core/components/bridge-common/src/config.rs:272,452`.

**Done when:** `assess` classifies every field, and tests cover InPlace and
Recreate.

<a id="bs-13"></a>

#### Stop concurrent control calls from failing delivery (BS-13)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

`BridgeControl::request` uses `try_lock`. A concurrent `control().status()`
call therefore makes delivery fail with `Busy`, and `invalidate` drops the
caller's control socket. The `producer_status` error is swallowed.

**What remains:**

- Use a queued lock or one connection per caller.
- Propagate the `producer_status` error.

**Example:** polling bridge status from management during load produces
spurious `Busy` delivery failures.

**Evidence:** `drasi-core/components/bridge-common/src/client.rs:39-41,141-146`.

**Done when:** a concurrent-control test delivers with no `Busy`.

<a id="bs-14"></a>

#### Fix egress pending state and allow seal retry (BS-14)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

`handle` calls `begin`, which sets `pending`, before it validates the input.
The operation guard's `Drop` clears only `in_flight`, so a rejected input
leaves the sender "still owning an unresolved input". Seal marks the binding
sealed before the remote cut, so a failed remote seal cannot be retried.

**What remains:**

- Set `pending` only after validation.
- Allow a failed remote seal to be retried.

**Example:** send an envelope on the wrong port, then seal. The seal fails with
`AcceptanceUnknown`.

**Evidence:** `drasi-core/components/reactions/bridge/src/component.rs:237-243`;
`drasi-core/components/bridge-common/src/boundary.rs:234-257,275-285,368-377`.

**Done when:** tests cover a rejected input followed by a seal, and a retried
seal after a remote failure.

<a id="bs-21"></a>

#### Align ALPN with the protocol and reduce round trips (BS-21)

**Kind:** Improvement. **Priority:** Low. **Effort:** Medium.

The ALPN is `drasi-bridge/1` but the protocol is version 2, and there is no
version negotiation. Every `handle` makes an extra `producer_status` round
trip. TLS pins cannot rotate. Shared with Source BR-11 and BR-12.

**What remains:**

- Align ALPN with the protocol and negotiate versions.
- Remove the per-`handle` status round trip.
- Support pin rotation.

**Example:** a protocol-3 receiver cannot reject a protocol-2 sender during
ALPN.

**Evidence:** `drasi-core/components/bridge-common/src/transport.rs:16`;
`drasi-core/components/bridge-common/src/protocol.rs:16`;
`drasi-core/components/bridge-common/src/receiver.rs:380-400`.

**Done when:** versions are negotiated, and `handle` makes one round trip.

<a id="bs-30"></a>

#### Add bridge reaction tests (BS-30, Reaction X-02)

**Kind:** Qualification. **Priority:** High. **Effort:** Medium.

The reaction crate has no tests of its own.

**What remains:** add tests for:

- retry exhaustion with attempts above 1;
- a receiver paused beyond the budget;
- a receiver restart mid-frame;
- `AcceptanceUnknown` resolved through receipts;
- a volatile restart;
- stop during `handle`;
- erase;
- concurrent control;
- a limits-only change.

Run the conformance kit. Cover partition qualification
with [CW-05](#cw-05) and [CW-91](#cw-91).

**Example:** kill the receiver after it accepts a frame but before the receipt.
The sender should resolve the outcome through the receipt lane.

**Evidence:** `drasi-core/components/reactions/bridge/` has no
`tests/` directory and no `#[cfg(test)]` module.

**Done when:** the listed scenarios run in CI.

<a id="plugin-legacy-reactions"></a>

### Reactions without a plugin

These legacy reactions have no plugin. They were dropped with the legacy model
([CW-44](#cw-44)); their crates are kept for reference in
`drasi-core/components/legacy/reactions/`. Every port must meet the
[reaction guide](../../components/reactions/STANDARD.md) and use the
shared renderer and retry policy. Where the destination can confirm, it should
use the `DeliveryRunner` with an idempotency key built from the delivery ID.
The file reaction is covered by the capture reaction's [CP-03](#cp-03).
`WorkerTelemetry::reaction_work` and `reaction_batch_work`
(`lib/src/observability/worker.rs`) are used only by these retired crates and
a unit test: use them in the ports or delete them.

<a id="reaction-d-7"></a>

#### Decide which reactions are ported (Reaction D-7)

**Kind:** Decision. **Priority:** High.

Each reaction below is dropped until ported. The recommendation:

- Port aws-sqs, rabbitmq, loki, eventgrid, azure-storage, a2a, dashboard and
  mcp.
- Extend capture into a `file` reaction ([CP-03](#cp-03)).
- Platform: the owner decides with the Drasi Platform roadmap.

**Example:** a Drasi Server configuration that uses `kind: rabbitmq` has no
plugin to select until LR-03 is done.

**Done when:** each reaction has a recorded port or retirement decision, and the
LR items below match it.

<a id="lr-02"></a>

#### aws-sqs: reaction with stable deduplication IDs (LR-02)

**Kind:** Issue. **Priority:** Medium. **Effort:** Medium.

The legacy reaction set `MessageDeduplicationId` to a random UUIDv4, so a
retried send defeated FIFO deduplication.

**What remains:**

- Build a delivery reaction (`DeliveryReactionMode::External`).
- Derive the deduplication ID from the delivery ID.
- Optionally use `SendMessageBatch` with per-entry results.
- Template the body, attributes and `message_group_id`.
- Use activation credentials.

**Example:** a retry after a lost `SendMessage` response must not create a
second FIFO message.

**Evidence:** `drasi-core/components/legacy/reactions/aws-sqs/src/reaction.rs:280`.

**Done when:** an SQS reaction exists, and a retry of the same item is
deduplicated by SQS.

<a id="lr-03"></a>

#### rabbitmq: reaction with publisher confirms (LR-03)

**Kind:** Issue. **Priority:** Medium. **Effort:** Medium.

The legacy reaction published without publisher confirms, so its checkpoint
did not prove broker acceptance.

**What remains:**

- Build a delivery reaction (`DeliveryReactionMode::External`) with confirms.
- Set AMQP `message_id` from the delivery ID.
- Support TLS.
- Reconnect through the shared retry policy.

**Example:** a broker crash after `basic_publish` returns must not lose a
message whose checkpoint has advanced.

**Evidence:** `drasi-core/components/legacy/reactions/rabbitmq/src/rabbitmq.rs:345`
(no `confirm_select` in the crate).

**Done when:** completion waits for a broker confirm, and tests cover a broker
restart.

<a id="lr-04"></a>

#### loki: thin reaction (LR-04)

**Kind:** Issue. **Priority:** Medium. **Effort:** Small.

Loki needs label templates, a tenant header, bearer or basic authentication,
and deterministic timestamps for Loki deduplication. The http-reaction cannot
express these without new helpers.

**What remains:**

- Build a reaction on the `DeliveryRunner` with these features.
- Derive timestamps from the delivery identity.

**Example:** `tenant_id: team-a` must send `X-Scope-OrgID: team-a`, and a
replayed push must not duplicate log lines.

**Evidence:** `drasi-core/components/legacy/reactions/loki/src/config.rs:38-40`;
`drasi-core/components/legacy/reactions/loki/src/descriptor.rs:81-93`.

**Done when:** a Loki reaction exists, and a replay produces no duplicate
entries.

<a id="lr-05"></a>

#### eventgrid: reaction with deterministic event IDs (LR-05)

**Kind:** Issue. **Priority:** Low. **Effort:** Small to medium.

The legacy reaction derived a UUIDv5 event ID from the reaction, query,
sequence, operation and index. A reaction must keep IDs stable, seeded from the
delivery identity.

**What remains:**

- Build a delivery reaction (`DeliveryReactionMode::External`).
- Support the CloudEvents and EventGrid schemas.
- Support access key or Entra ID authentication.

**Example:** a retried publish must carry the same event `id`.

**Evidence:** `drasi-core/components/legacy/reactions/eventgrid/src/event.rs:43,70-78`.

**Done when:** an Event Grid reaction exists, and a retry carries the same event ID.

<a id="lr-06"></a>

#### azure-storage: reaction on a current SDK (LR-06)

**Kind:** Issue. **Priority:** Low. **Effort:** Medium to large.

The legacy reaction wrote to Blob, Queue and Table storage on the 0.21 Azure
SDK.

**What remains:**

- Port all three targets.
- Make blob and table writes idempotent on keys derived from the delivery ID.
- Document queue delivery as at-least-once.
- Move to the current SDK.

**Example:** a replayed table write should upsert the same row key.

**Evidence:** `drasi-core/components/legacy/reactions/azure-storage/Cargo.toml:48-52`.

**Done when:** a reaction on the current SDK exists, and blob and table
replays are idempotent.

<a id="lr-07"></a>

#### a2a: reaction with task-activation state (LR-07)

**Kind:** Decision and Issue. **Priority:** Low. **Effort:** Medium to large.

The legacy reaction kept per-key task-activation state and sent A2A messages.
A port needs a decision on where that state lives: in the destination or in
component state (`HostServices::component_state`).

**What remains:**

- Decide where the state lives.
- Build a delivery reaction (`DeliveryReactionMode::External`) using a deterministic message ID as the
  idempotency key.

**Example:** a one-shot activation that is retried must reuse its
`message_id`.

**Evidence:** `drasi-core/components/legacy/reactions/a2a/src/activation.rs:83,133`;
`drasi-core/components/legacy/reactions/a2a/src/process.rs`.

**Done when:** an A2A reaction exists, and its state ownership is documented.

<a id="lr-08"></a>

#### dashboard: server-style reaction or rebuild on SSE (LR-08)

**Related review finding:** [CR-K16](#cr-k16), the legacy dashboard's heuristic
matching when row identity is unknown; a port uses canonical row signatures.

**Kind:** Decision and Issue. **Priority:** Low. **Effort:** Large.

The legacy dashboard was an HTTP and WebSocket server with its own persisted
dashboards. A plugin needs server-style exposure (Reaction X-12), the
output-snapshot reader and component state for saved dashboards. The
alternative is to rebuild the UI on the SSE reaction.

**What remains:** choose an approach and implement it.

**Example:** saved dashboards must survive a restart.

**Evidence:** `drasi-core/components/legacy/reactions/dashboard/src/storage.rs`;
`drasi-core/components/legacy/reactions/dashboard/src/api.rs`.

**Done when:** a dashboard plugin serves live and saved dashboards.

<a id="lr-10"></a>

#### mcp: server-style reaction (LR-10)

**Related review findings:** [CR-P11](#cr-p11), stable-key removal rather than
linear search, and [CR-P12](#cr-p12), configurable allowed origins. Carry these
into the plugin's design.

**Kind:** Issue. **Priority:** Low. **Effort:** Medium to large.

The legacy reaction was an MCP server with resource subscribe, unsubscribe and
list. A plugin needs Streamable HTTP per Reaction X-12, `resources/read`
from output snapshots, bearer authentication and a session cap.

**What remains:** build the reaction.

**Example:** an MCP client subscribes to a query resource and receives
updates.

**Evidence:** `drasi-core/components/legacy/reactions/mcp/src/mcp.rs:1220-1321`.

**Done when:** an MCP reaction serves subscribe and read with authentication.

<a id="lr-11"></a>

#### platform: owner decision (LR-11)

**Related review finding:** [CR-P16](#cr-p16), the legacy reaction's timing
placeholders; a port reports measured phases.

**Kind:** Decision. **Priority:** Low. **Effort:** Medium if ported.

The platform reaction was never published. The owner decides with the Drasi
Platform roadmap ([Reaction D-7](#reaction-d-7)). If it is ported, it becomes a delivery reaction
using a Redis pipeline with control-event mapping.

**Evidence:** `drasi-core/components/legacy/reactions/platform/`.

**Done when:** the decision is recorded, and the reaction is either ported or
retired.

<a id="codebase-health"></a>

## Codebase health

These entries change no feature. They come from a review of drasi-core's size,
duplication, dependencies and comments, whose suggested order is followed
here:

1. Delete leftover code, unused dependencies and unused imports. Done: the
   leftover template engines, connection stacks and helpers are gone, the
   copied DrasiLib test modules share `lib/tests/support`, and the workspace
   warns on unused code (`unused = "warn"` in `Cargo.toml`).
2. Standardise dependencies: [CW-126](#cw-126). Done for TLS and the major
   library versions; SQL Server's TLS exception, toml, utoipa, bincode and
   smaller moves remain.
3. Fix the copies that have drifted apart, which are behaviour bugs:
   [CW-127](#cw-127). Done.
4. Consolidate the remaining copies: [CW-128](#cw-128). Done except the
   SQLite and SQL Server snapshot workers, the jq and map clone, the
   remaining hand-built test setups and the crate-layout and debatable
   decisions.
5. Split the controller and slim query hosting: [CW-34](#cw-34).

The comment work is separate: [doc comments](#cw-129),
[comment pruning](#cw-130) (deferred), [licence headers](#cw-131) and
[`SAFETY` comments](#cw-132). Small repository fixes are [CW-133](#cw-133).
The books and guides are refreshed once at the end: [CW-134](#cw-134).

<a id="cleanup-pass"></a>

### Cleanup pass (waves 0 and F to M)

A second codebase review, after waves A to D, produced a cleanup pass that
runs before the feature work in this backlog. It changes no feature. Entries
it takes on, wholly or in part, carry a **Cleanup pass** line naming the
wave; whatever the line leaves out stays here.

| Wave | Content | Entries taken on |
|---|---|---|
| 0 | Build and test speed, measured before and after: test plugins recompiling on every run, the MySQL container suite, DrasiLib's 84 test programs, debug info in test builds | [CW-87](#cw-87), [CW-128](#cw-128) item 3 |
| F | Correctness: one retry classification, one `sslMode` meaning, worker-start helper, kept error causes, the Host SDK's TLS provider | [CW-127](#cw-127), [CW-135](#cw-135) |
| G | Dead code, old aliases and settings keys, unused dependencies and features, narrowed visibility | [CW-126](#cw-126) (small moves), [CW-24](#cw-24) (`diag!`, profiling), [CR-C01](#cr-c01) |
| H | Remaining duplication | [CW-128](#cw-128), [CW-96](#cw-96), [NI-03](#ni-03), [BS-01](#bs-01), [Source X-05](#source-x-05) (bridge reaction) |
| I | Names: retire "computation" and "v1", one word per concept, kind identifiers, settings casing and units, metric names | – |
| J | Plugin SDK, plugin interface and DrasiLib's public API | [CW-69](#cw-69), [Source X-05](#source-x-05) (typed errors), [Source X-08](#source-x-08) (export macro) |
| K | Errors, logging and lifecycle consistency | [CW-22](#cw-22) (code), [CW-17](#cw-17), [CW-24](#cw-24), [CW-132](#cw-132), [Source X-08](#source-x-08), [PG-20](#pg-20), [SQ-10](#sq-10), [BS-20](#bs-20), [BR-10](#br-10) (part), [MY-19](#my-19) |
| L | Structure and layout: workspace folders, `#[path]`, large files, database-family layout, examples | [CW-34](#cw-34), [CW-128](#cw-128) item 4, [MY-17](#my-17) |
| M | Doc-comment review | [CW-129](#cw-129) |

Progress: the cleanup pass is complete (waves 0 and F to M and the Wave M
follow-up fixes; Gates 1 to 5 passed). The workspace folder reorganisation
(R2S-07) was dropped by owner decision. Remaining from the pass: the deeper
controller items of [CW-34](#cw-34) (one event/completion dispatch path,
single-owner state types, shared commit/recovery steps);
`Binlog::decode_inner` (248 lines); the HTTP reaction's `delivery-receiver`
dependency on drasi-lib; the `examples/query` folder name; undocumented
internal public items ([CW-129](#cw-129)); `Duration` month normalisation
(it normalises one step only, and subtracting from 0 months gives "year − 1,
12 months"); and the plugin SDK's host-only
wire structs (`BeginBatch`, `HandleOperation`, `FactoryDeliveryReaction`,
the transport helpers) that are still reachable from plugin code.

Review 3, a third read-only review at `c636b2c01`, was followed by waves N
(errors and lifecycle), O (names and settings) and P (dead code,
duplication, structure and docs) and a rule-compliance sweep; all are done.
The summary, decisions and wave reports are in the coordinator's
`docs/review-3/`. What they left is recorded in [CW-22](#cw-22) (graph
invariant `expect`s, wide lint allows, Host SDK callback tables, causeless
and string errors), [CW-17](#cw-17) (`parallel_solver`), [CW-32](#cw-32)
(remaining polls), [CW-69](#cw-69) (test-only public items, index-provider
and type-suffix names), [CW-128](#cw-128) (SQLite and SQL Server snapshot
workers, the jq and map clone, RocksDB test setups, epoch-millisecond
helpers, crate layout), [CW-133](#cw-133) (CI checks, the instance host's
control-protocol casing, kind literals in tests, an unused example
dependency), [CW-134](#cw-134) (stale guide statements),
[Source X-03](#source-x-03) (splitting `ioTimeoutMs`),
[HS-30](#http-delivery-qualification) (`HttpDeliveryEndpoint` tests),
[CW-124](#cw-124) and [CW-37](#cw-37) (intermittent tests),
[reactions without a plugin](#plugin-legacy-reactions) (reaction work
telemetry), and [Phase 2](#phase-2-review-3-renames) (renames the consumers
must follow).

CI and build and test tooling found by the review are recorded in
[CW-85](#cw-85), [CW-87](#cw-87) and [CW-133](#cw-133); the docs layout and
generated configuration tables in [CW-134](#cw-134); a new kit case in
[DX-11](#dx-11).

<a id="cw-126"></a>

### Standardise on one TLS stack and one version of each library (CW-126)

**Kind:** Maintainability improvement. **Area:** Core workspace, plugins and
CI; coordinated with Drasi Server. **Priority:** Medium. **Effort:** Medium.

**Cleanup pass (done):** Wave G takes the small moves (`lazy_static`/`once_cell`, the hasher, `futures`, `serde_yaml`, notify, toml, utoipa). The SQL Server TLS exception, bincode and Drasi Server stay here.

Drasi Server builds Core through path dependencies in one dependency graph and
one lock file, so Server's choices constrain Core's.

**Done:**

- **TLS** (`7fbee0bb`, `3b5b6648`). Every plugin except the SQL Server ones
  uses rustls with the ring provider passed explicitly. PostgreSQL
  (replication, snapshots and the stored-procedure reaction) and MySQL
  replication moved from native-tls to rustls through
  `drasi-network-common`'s `client-tls` feature, which trusts the OS store
  plus configured CAs and keeps the `sslmode` and client-certificate
  behaviour; their vendored OpenSSL went with it. Every reqwest client is
  built from a ring configuration (`drasi-http-common`'s `client` feature).
  `oci-client` (the Host SDK's `registry` feature and `xtask`) installs ring
  as the process default only when none is installed. aws-lc-rs is in no
  default build graph.
- **Versions** (`3b5b6648`, `35b53677`, `98f415d7`). Core's graph has one
  reqwest (0.13, `rustls-no-provider`), axum (0.8), tower (0.5), tower-http
  (0.6), handlebars (6, only in `template-common` and `mapping-common`),
  prost (0.14), redis (0.27), uuid (1) and priority-queue (2). Core's own
  crates use thiserror 2. `statistical` is replaced by the same arithmetic in
  `drasi.stdevp` ([CW-135](#cw-135)).
- **Cleanup pass, Wave G:** `lazy_static` and `once_cell` → std `LazyLock`;
  the persisted hashers in `drasi_core::hashing` (output pinned by a test);
  one `futures` crate; `serde_yaml` → `yaml_serde` (maintained by the YAML
  organisation); notify 8; toml 1 (`plugins.lock` output pinned
  byte-identical); utoipa 5 (core-types schema JSON unchanged); 7 unused
  dependencies removed.
- **Counts.** `cargo tree -d --workspace` lists 32 crates at more than one
  version (53 before the work, 35 before Wave G); Cargo.lock has 746 packages
  (800, then 763).
- The code-name check allows the `rustls-native-certs` names (`9babb67e`).

**What remains:**

- **SQL Server TLS, a recorded exception.** The SQL Server source, bootstrap
  provider and stored-procedure reaction (`mssql-common`) keep native-tls and a
  cfg-linux vendored OpenSSL, because tiberius 0.13's rustls backend needs
  aws-lc-rs. So the CI OpenSSL setup stays (`Dockerfile.cross-musl`,
  `Dockerfile.cross-musl-aarch64`, `Dockerfile.cross-gnu-aarch64`,
  `Dockerfile.cross-windows-gnu`, and the vcpkg/MSVC step in
  `publish-plugins.yml`). The Windows vcpkg step looks unused, because the
  `openssl` dependency is cfg-linux; check that before removing it. The
  exception ends when tiberius offers rustls with a chosen provider, or with a
  patched tiberius.
- **Newer majors:** utoipa 6 and notify 9 are out; Core is on 5 and 8.
- **Duplicates that come from third-party crates**: rand 0.8, 0.9 and 0.10;
  sha2, digest, hmac and crypto-common 0.10 and 0.11; base64; getrandom;
  hashbrown; itertools; nom 7; rustc-hash 1; thiserror 1 (tiberius,
  `mysql_common`, `jsonpath-rust`, `x509-parser`); socket2 0.5 (redis 0.27),
  and others. Moving Core's own crates does not remove them; they go when
  those crates move. Consider setting `deny.toml`'s
  `multiple-versions = "allow"` to `warn` once the list is short.
- **Not started:** chrono only for time.
- **bincode → rmp-serde** is **a persisted-format change**. bincode defines the
  index value encoding (`storage_models/stored_value.rs` in
  `drasi-index-common`, shared by both index crates), the source-transaction frame overheads (`STORED_FRAME_OVERHEAD`,
  `STORED_OPERATION_OVERHEAD` in `contracts/src/source/transaction.rs`) and
  the schema encoding `drasi-query-row-bincode1`
  (`contracts/src/wire/query_codec.rs`); `sqlite-common` and the SQLite bootstrap
  provider size byte budgets with `bincode::serialized_size`. Switching needs
  new format or schema versions or a reset of stored data ([CW-18](#cw-18)),
  plus `set_max_depth`, because rmp-serde limits nesting to 1024 by default
  and bincode has no limit ([CW-19](#cw-19)).
- **Drasi Server** has to regenerate its lock and move to axum 0.8 and
  reqwest 0.13 ([Phase 2](#phase-2)). Until it installs a crypto provider
  itself, the Host SDK registry's OCI client installs ring as its process
  default.

**Keep:**

- the exact OpenTelemetry pins (`opentelemetry` `=0.33.1`,
  `tracing-opentelemetry` `=0.34.0` in contracts, plugin-sdk, host-sdk and
  lib): Server composes DrasiLib's span-processor types into its tracer
  provider, so the versions must be identical (Server's OBS-01 baseline);
- Server's exact pins, which cap Core's requirements: `tracing =0.1.44`,
  `tracing-subscriber =0.3.23`, `tracing-log =0.2.0`, `prost =0.14.4`,
  `metrics =0.24.6` and, for tests, `wiremock =0.6.5`;
- one version of each crate that declares `links`: `libsqlite3-sys` (through
  rusqlite 0.32) and `librocksdb-sys`. Bump Core and Server together;
- the toolchain floor, Rust 1.95.0 (`rust-toolchain.toml`, `rust-version`):
  every new version must build on it, and a pin below a version that needs a
  newer compiler must say so in a comment;
- the allocator bans in `deny.toml` (issue #378);
- an explicit crypto provider in every rustls client. If ring and aws-lc-rs
  are both compiled into one `cdylib`, `CryptoProvider::get_default()`
  auto-detection panics (issue #781). Respect Server's floor of
  rustls ≥ 0.23.45 (RUSTSEC-2026-0285).

Verify each step with per-package builds (`cargo check -p <crate>` for each
feature set, including the CI sets), because workspace feature unification
can hide a crate that no longer selects a feature it needs (#626).

**Evidence:** `drasi-core/Cargo.toml` and the member manifests;
`drasi-core/deny.toml`; `drasi-core/components/network-common/src/client_tls.rs`;
`drasi-core/components/http-common/src/client.rs`;
`drasi-server/Cargo.toml`; `drasi-server/docs/observability-baseline.md`;
`drasi-server/docs/server-security-dependencies.md`.

**Done when:** the SQL Server exception is resolved or kept by decision, each
library above has one version in Core's own crates, persisted bincode data is
versioned or refused, and Drasi Server builds against the result.

<a id="cw-128"></a>

### Consolidate the remaining copied code (CW-128)

**Kind:** Maintainability improvement. **Area:** Plugins, shared plugin
crates and test support. **Priority:** Medium. **Effort:** Medium.

**Cleanup pass (done except Wave L/M):** Wave 0 (item 3, `mysql-common`'s container tests), Wave H (items 1, 2, the rest of 3, and 5) and Wave L (item 4).

**Done:** each of these copies now has one shared implementation. Where the
copies differed, the shared one picks one behaviour, and new tests pin it:

| Copies | Commits | Shared implementation |
|---|---|---|
| Stored-procedure reaction scaffolding: the factory, update planning, `DeliveryHandler::handle`, rendering, lifecycle and erase of the three reactions. The MySQL reaction's runtime and configuration left `mysql-common`, and with them its second stored-procedure reaction type | `29523bd4` (some of its deletions are in `3c8567c2`) | `drasi_storedproc_common::reaction` (`StoredProcBackend`, `StoredProcReaction<B>`, `StoredProcFactory<B>`, `plan::<B>`), `commands` (`Commands`, `RenderError`) and `update::assess::<B>`. Each database keeps its `Session`, error classification and parameter conversion |
| Client TLS settings (six models) | `83ac3ce5`, `e7bd6b3e`, `37c1914e` | `drasi_network_common::client_tls::ClientTls` (feature `client-tls`): `tlsCaPem`, `tlsClientCertificatePem` and `tlsClientPrivateKeyPem`, one 256 KiB limit, one validation at configuration time; `drasi_mssql_common::client::apply_client_tls` adapts it for Tiberius |
| Database reconnect loops and transport-error checks (PostgreSQL and SQL Server source workers, `mysql-common`'s replication source) | `e940fe94`, `5f29609d` | `drasi_contracts::runtime::reconnect::reconnect_loop` and `drasi_contracts::is_transport_failure`; SQL codes stay per database |
| PostgreSQL snapshot reader (source and standalone provider) and the four `quote` copies | `3c8567c2` | `drasi_postgres_common::snapshot::CursorReader` with `RelationPolicy::{Published, Readable}` and batched fetches; `drasi_postgres_common::{quote_identifier, quote_literal}` |
| Standalone snapshot worker (SQLite, HTTP and PostgreSQL providers, `mysql-common`'s replication snapshot) | `89a7c133` | `drasi_contracts::workers::SnapshotWorker` |
| HTTP bootstrap provider's client and the HTTP authentication models | `2821cbf0` | `drasi_network_common::http_client::builder` (with `ClientTls`, `maxRedirects` and `httpVersion`); webhook checks in `network-common`'s `Authenticator` (feature `request-signatures`); secrets from secret references ([HT-04](#ht-04)); retries through `drasi_contracts::runtime::reconnect::delay` |
| Small checks: `validate_request` (four), `validate_query_scope` (six), `same_plan` (four), `table_selected` (four) | `32f293bc`, `539f237e`, `0740795c`, `3be67035` | `drasi_plugin_sdk::{ensure_coordinated_request, SubscriberScope, bootstrap::validate_subscriber_scope}`, `Assessment::preserves_at`, `drasi_contracts::labels_select` |
| The cancellation and deadline race (three `bounded` copies and the inline races) | `c45b74a5` | `OperationScope::run`, `drasi_contracts::lifecycle::{run_within, Interrupted}` |
| `TableKey` types (`mysql-common`, `mssql-common`, `sqlite-common`, the SQLite source and bootstrap provider) | `5ac8361d` | `drasi_contracts::TableKey` (`keyColumns`; the snake_case `key_columns` is refused) |
| Test support: `lifecycle_contexts` and `eventually`, eleven `free_port()` copies, the certificate helpers and the database container harnesses | `a8aa39b2`, `54a4c0ef` (the CI integration-test matrix finds suites that use the shared fixtures) | `drasi_lib::test_support::lifecycle_contexts` and DrasiLib's `test_fixtures`; `drasi_plugin_sdk::testing::network` (`free_port`, `self_signed`, `TestCa`); `shared_tests::databases` (`postgres()`, `mysql(version)`, `mssql()`) |

User-visible changes, recorded in the plugins' CONFIGURATION and DESIGN
documents:

- **Renamed TLS keys.** The MySQL source and bootstrap provider's
  `tlsClientCertPem` and `tlsClientKeyPem` are now `tlsClientCertificatePem`
  and `tlsClientPrivateKeyPem`, and SQL Server's `trustedCaPem` is now
  `tlsCaPem`. The old names are refused (the cleanup pass removed their serde
  aliases).
- **TLS checks.** Every PEM value may be up to 256 KiB, and is parsed when the
  configuration is checked, so a malformed CA or an unpaired certificate and
  key is refused at create or update. PKCS#8, PKCS#1 and SEC1 keys are
  accepted. The PostgreSQL source and standalone provider and the MySQL reaction
  gained mutual TLS. The PostgreSQL and MySQL reactions refuse any TLS setting
  unless `sslMode` is `require`.
- **HTTP secrets.** The HTTP source's webhook `secretEnv` and `tokenEnv`, and
  the HTTP bootstrap provider's `*Env` keys, are refused. They are now
  `secret`, `token`, `value`, `username`, `password`, `clientId` and
  `clientSecret`, and the secret ones take secret references. The webhook
  bearer check accepts any case of the scheme.
- **HTTP bootstrap provider.** New `tlsCaPem`, `tlsClientCertificatePem`,
  `tlsClientPrivateKeyPem`, `maxRedirects` (default 0; redirects stay on the
  same origin) and `httpVersion` (default `http1`). Retries use jittered
  backoff and honour `Retry-After` on 429 and 503.
- **Reconnects.** The PostgreSQL and SQL Server sources log `Reconnecting`
  and `Ready`, and wait for Resume while paused. SQL Server bounds a reopen by
  `connectTimeoutMs` plus `commandTimeoutMs`. A permission, invalid-input,
  invalid-data (such as a refused certificate) or unsupported I/O error ends
  the reconnect at once.
- **Scopes and tables.** All four coordinators compare the activation
  credential binding; every factory requires its query scope, and the paired
  providers check the instance. Tables take `keyColumns` (the snake_case
  `key_columns` is refused), and a table named only by a requested relation
  label is read.
- **Stored-procedure reactions.** An expired start deadline is retryable, erase
  is bounded by the lifecycle deadline and reports the manual `DELETE`
  statements when it has no login, and an authentication or permission
  failure during erase is terminal.

Deliberate differences: the sources keep opportunistic TLS by default and
the reactions verified `require`; database clients trust the system roots and the
HTTP and gRPC clients the bundled Mozilla roots; SQL Server keeps native-tls
and cannot present a client certificate; and the Host SDK's MySQL fixture
keeps its engine-CLI lifecycle, because its teardown tests check volume
ownership that a testcontainers start cannot observe.

**What remains:**

Done in the cleanup pass's Wave H: `PostgresTableKey` is replaced by
`drasi_contracts::TableKey` (`bdcec997`); DrasiLib's cancellation races share
one helper, and the Host SDK proxy's race stays separate on purpose, because
there a reply that has already completed wins over cancellation (`76456c7e`);
the stored-procedure reactions' live suites use `shared_tests::databases`
(`22baaac1`); nine redacting `Debug` implementations are `SecretString`
fields, which print `<redacted>` (`1d406da9`).

Left by review 3's Waves N and P1 (reports in the coordinator's
`docs/review-3/`):

- **Paired snapshot workers.** The SQLite and SQL Server paired snapshots do
  not use `drasi_contracts::workers::SnapshotWorker`; MySQL's and the
  standalone providers' do. SQLite can run a snapshot on the live worker
  through the journal lane, holds a per-run file lease released at join and
  cancels through a watch (`sqlite-common/src/capture/snapshot.rs`). SQL
  Server's run owns its worker and caches one completion for several
  readers, and `mssql-common/src/capture/catch_up.rs` keeps its own
  `stop: watch::Sender<bool>`. Moving them needs a run-without-worker mode
  and a cached-result mode in `SnapshotWorker`.
- **jq and map middleware.** `middleware/src/jq.rs` and `map.rs` repeat
  about 70 lines of rule walking, but jq rules are strings, map rules are
  JSONPath, and each has its own `MapOperation`. Sharing the walk needs a
  trait over both; decide whether it is worth it.
- **Hand-built RocksDB setups.** 43 files build `RocksIndexOptions` or a
  RocksDB memory budget by hand. Production code keeps its own (the builder,
  `lib/src/indexes.rs`, the Host SDK's `management/durability.rs`, the
  instance host and the RocksDB plugin). About 30 tests and benches could use
  `drasi_index_rocksdb::testing::{provider, options, options_with_budget}`
  (feature `test-support`), for example `lib/tests/queries/` and
  `lib/tests/recovery/consumer_recovery.rs`, the Host SDK's
  `query_observability.rs` and `sqlite_components/components.rs`, the
  PostgreSQL `live_transactions` tests and `lib/benches/core_workload.rs`.
- **Epoch-millisecond helpers** in instance-host, network-common, the plugin
  SDK's capture and core-types handle errors differently (nanoseconds, a
  typed error, an `anyhow` error); only the identical pair was merged. Merge
  them under one rule or record the differences. The MySQL tests'
  `scope(deadline, token)` stays separate from the plugin SDK's
  `contexts::scope_with_deadline`, because it takes the caller's
  cancellation token.

4. **Crate layout (decide).** Done in Wave L3: `mapping-common` renders
   through `template-common`'s engine (`a19dcc5f0`), and the adaptive
   batcher is in `network-common`, which `http-common` now depends on
   (`c3b1fe886`). The remaining recommendations are:
   - keep the stored-procedure split between `storedproc-common` and the
     database `*-common` crates, which own the driver-specific session,
     parameters and errors;
   - move MySQL's stored-procedure connector
     (`mysql-common/src/storedproc`) into the MySQL stored-procedure
     reaction, where PostgreSQL's and SQL Server's already are;
   - the mock bootstrap provider (`sources/mock/src/bootstrap.rs`) and the
     identity test fixture (`components/identity/test-fixture`) stay where
     Wave L3 left them; moving either needs a new crate;
   - keep the thin crates, because a plugin is a crate, and fold
     `middleware-common` into the Continuous Query only if nothing else uses
     it;
   - keep `core-types` beside `contracts`, so the engine does not depend on
     the codecs and schemas.
5. **Debatable (decided in Wave H; kept as they are):**
   - the lifecycle contexts and control types: the control enums already have
     one definition in `drasi-contracts`; still to add, a test that
     round-trips every variant through the Host SDK's translation;
   - leave the JSON and MessagePack envelope codecs' parallel types until a
     format version change, because they are wire and persisted forms;
   - the database connection-settings checks: no three copies are identical;
   - change the per-database element-ID encodings only with a new identity
     scheme version;
   - the JSON path resolvers (`http-common`'s bootstrap response and
     pagination paths and `mapping-common`'s): deferred, because merging
     them changes which paths resolve; do it behind a table of every path
     form used today.

   Each database's driver, session, value decoding and parameter binding, and
   the continuous models' row diffing, stay separate.

**Done when:** each remaining item is consolidated or recorded as a
deliberate difference, with the existing tests passing unchanged.

<a id="cw-129"></a>

### Review every doc comment for accuracy and completeness (CW-129)

**Kind:** Documentation quality. **Area:** All crates. **Priority:** Medium.
**Effort:** Large.

**Cleanup pass:** Wave M, after the renames and moves.

drasi-core has about 25,000 lines of doc comments (`///`, `//!`, `/** */`,
`/*! */`): about 21,500 in production code and 3,800 in tests. They have not
been reviewed as a whole since the plugin model replaced the legacy one.

**Done in the cleanup pass (Wave M):** every doc comment was reviewed; the
plugin SDK, plugin ABI, contracts and core-types document every public item
and warn on missing docs; DrasiLib's and the Host SDK's public surfaces and
every plugin crate are documented; rustdoc builds without warnings. Still
undocumented: about 1,330 public items in DrasiLib's graph internals, 154 in
the Host SDK and 1,077 in the larger `*-common` crates; the graph internals
(about 5,000 doc lines) and the Host SDK `plugins/` internals (about 2,000)
had a targeted scan rather than a line-by-line read.

**What remains:**

- Read every doc comment against the current code. Fix statements that are
  no longer true, fill gaps on public items (what it does, errors, panics,
  cancellation and ordering guarantees), and bring the wording to one
  standard.
- Start with the public surfaces vendors and embedders read: `drasi-contracts`,
  `drasi-plugin-sdk`, `drasi-host-sdk`, `drasi-plugin-abi` and `drasi-lib`
  ([CW-69](#cw-69) curates the API itself).
- Nine `/** … */` blocks in `shared-tests/src/use_cases/*/queries.rs` are
  doc comments that hold YAML; make them plain comments or constants.

Doc comments are never removed by the comment pruning in [CW-130](#cw-130).

**Done when:** every crate's doc comments have been reviewed and corrected.

<a id="cw-130"></a>

### Prune comments that add nothing (CW-130)

**Kind:** Maintainability improvement. **Area:** All crates.
**Status:** USER-DEFERRED. **Effort:** Medium.

Besides the licence headers, drasi-core has about 7,100 lines of plain
(non-doc) comments. About two-thirds should stay: why, invariant and
rationale comments, `SAFETY` justifications and tool directives (DevSkim
suppressions, mdBook `ANCHOR` markers). About 2,250 lines (± 600) could go:

| Kind | Lines | Action |
|---|--:|---|
| Restates the code | about 1,400 (70% in tests) | remove |
| Section headers and separators | about 630 (75% in tests) | remove, or split the module instead |
| Commented-out code, mostly `println!` in `shared-tests` and `query-perf` | about 174 | remove |
| Narrative or history | about 20 | rewrite as one why-line where it explains a regression test |
| `TODO`/`todo` markers | about 10 | turn into backlog entries or issues |
| Internal plan tags | about 12 | drop the tag, keep the rationale |

**What remains:**

- Read each candidate; do not delete automatically. The automated
  "restates the code" classification is only about 40% precise, because many
  short comments carry one real reason. Delete a comment only when it adds
  nothing beyond the identifiers.
- Plan tags: `(SPA-7)` in `host-sdk/src/plugins/tests/delivery_reaction.rs`,
  `(LG-01)`–`(LG-03)` in `reactions/log/src/tests.rs`, `Decision D-8` in
  `sources/postgres/tests/live_transactions/main.rs`, `(HSA-3)` in
  `reactions/http/src/tests/delivery_reaction.rs`, `MS-15` in
  `mssql-common/src/capture/paging/tests.rs`, `Plan finding 1:` in
  `reactions/storedproc-mssql/src/tests/injection.rs`, and `stage 8b` in
  `lib/src/graph/engine/port_progress/tests/catch_up/subscription_property.rs`
  (rewrite those with [CW-121](#cw-121) to [CW-123](#cw-123)). Check
  `Decision D-8` against a durable design record before removing it. Wave P2
  removed `Decision D-9` (keeping its reason) and the plan tags in doc
  comments and production comments.
- History comments in test code, for example
  `sources/mysql/tests/live_replication/main.rs:693`.
- TODOs: `core/src/query/evaluator.rs` ([CR-C03](#cr-c03)), the `Arc<str>`
  notes in `middleware/src/{jq,map}.rs`, `query-ast/src/api.rs` and Garnet's
  `storage_models.rs` ([CR-P10](#cr-p10)). The two trait-upcasting notes
  ([CR-C01](#cr-c01)) are gone.
- Leave alone the CBOR byte annotations in
  `contracts/src/wire/graph_codec/tests.rs`, `// base64("n,,")` in
  `postgres-common/src/scram.rs` and the GQL text above expected ASTs in
  `query-gql/src/tests.rs`; they look like code but are not.
- Start where restating comments cluster: `lib/src/observability`,
  `lib/src/queries`, `middleware`, `http-common`, `core`'s aggregation
  functions, `query-perf`, and the `core` and `query-gql` tests.

**Done when:** the candidates have been read and the comments that add
nothing are gone, with no doc comment or rationale comment removed.

<a id="cw-131"></a>

### Decide the licence header form (CW-131)

**Kind:** Decision. **Area:** All crates. **Priority:** Low. **Effort:** Small
once decided.

1,643 of about 1,650 Rust files have a licence header. 677 use the full
13-line Apache header (about 10,800 lines in all) and 961 use a two-line form:

```rust
// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.
```

Using the two-line form everywhere would remove about 9,000 lines.

**What remains:** the Drasi maintainers decide whether the two-line form is
acceptable for every file. If it is, convert the full headers, add headers to
the files that have none, and add a check so that new files follow the form.

**Done when:** the decision is recorded and, if adopted, every file uses one
form and a check enforces it.

<a id="cw-132"></a>

### Mark every unsafe justification with `SAFETY:` (CW-132)

**Kind:** Maintainability improvement. **Area:** ABI, SDKs, Host SDK, index
crates and test support. **Priority:** Low. **Effort:** Small.

**Cleanup pass (done):** Wave K.

Wave K tagged the justifications with `SAFETY:` and turned on Clippy's
`undocumented_unsafe_blocks` lint in the workspace crates that use `unsafe`.
The isolated `lib/tests/handled-branch-ownership` workspace and its
`fixture` crate do not have the lint, and the fixture's unsafe blocks have no
`SAFETY:` comments.

**What remains:** add the comments and the lint there. Reviewing whether each
justification is correct is [CW-41](#cw-41) item 6.

**Done when:** every unsafe block and impl has a `SAFETY:` comment and the
lint enforces it.

<a id="cw-133"></a>

### Fix small repository problems (CW-133)

**Kind:** Issue. **Area:** Core repository and developer guide.
**Priority:** Low. **Effort:** Small.

**What remains:**

- The shared build folder `drasi-core/target-shared/` is not git-ignored
  (`.gitignore` ignores only `target/`), so `git status` lists it.
- CI builds no standalone `examples/lib` crate, so an API change can break
  them silently; only `observability` tracks a lock. Add a CI step that
  builds each of them, with `--locked` where a lock is tracked.
- CI checks that review 3 asked for:
  - `cargo machete` (unused dependencies), with the existing ignore lists
    (for example `grpc-common`'s `tonic`);
  - refuse `#[path]` in `src/` outside `#[cfg(test)]` modules. Test-only uses
    remain in `host-sdk/src/plugins/tests.rs`,
    `host-sdk/src/plugins/services/identity/tests.rs` and
    `lib/src/observability/tests/metrics.rs`, plus the
    `lib/tests/handled-branch-ownership` fixture crate's `src/lib.rs`;
  - flag source files over 1,500 lines. Two xtask files have no recorded
    reason: `xtask/src/main.rs` (3,151 lines; split by subcommand) and
    `xtask/src/bin/runtime-architecture/report.rs` (2,711; split collection
    from rendering).
- The instance host's control protocol and status messages are still
  snake_case; only the manifest became camelCase. `protocol.rs`
  (`ControlCommand`, `ControlRequest`, `ControlReply`, `ControlResponse`,
  `OperationPhase`, `OperationStatus`: `stop_tree`, `instance_id`,
  `operation_id` …), `host.rs` (`HostPhase`, `ComponentObservation`) and
  `supervisor.rs` (`ChildPhase`, `ChildIntent`, `ChildObservation`). Convert
  them, or record that the versioned control protocol (`CONTROL_VERSION`) is
  exempt.
- Kind literals left in tests whose crate does not depend on the plugin
  crate: about 30 `"drasi.standard/…"` literals and local `const` copies in
  the Host SDK tests (`plugin_pipeline`, `plugin_conformance`, `plugin_view`,
  `mock_source`, `network_loopback` …), the instance-host tests and
  `lib/src/observability/operations/tests.rs`.
- `lib/src/channels/events_test.rs` is a `_test.rs` file that wraps a second
  `mod tests`; follow the `<module>/tests.rs` rule.

The three broken links in the repository's documents are in
[CW-73](#cw-73).

**Done when:** `git status` is clean after a build into `target-shared`, CI
builds the standalone examples and runs the three checks above, and each remaining item is
fixed or recorded as deliberate.

<a id="cw-152"></a>

### Fix the rustdoc errors in drasi-contracts and drasi-lib (CW-152)

**Kind:** Cleanup. **Area:** Contracts, core (`lib`), CI.
**Priority:** Medium. **Effort:** Small.

The API documentation does not build with warnings denied, so broken
intra-doc links go unnoticed. These errors predate the Continuous Model
rename.

**Evidence:** `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps -p drasi-contracts`
fails on two links to feature-gated functions
(`configuration_change_schema` at `components/contracts/src/configuration_change.rs:24`,
`graph_definition_schema` at `components/contracts/src/definition.rs:13`;
it passes with `--all-features`). The same command for `-p drasi-lib`
reports ten errors: two links to the removed `DrasiLibBuilder::with_query`
(`lib/src/lib.rs:61,72`), `crate::ConfigurationStore::capabilities`
(`lib/src/definition/compatibility/host.rs:24`), and public docs linking
private items (`graph/engine/specification.rs:1237,1410,1415`,
`graph/engine/update_plan.rs:56`,
`graph/recovery/producer_progress.rs:606,610`,
`management/change_source.rs:451`). Run 13 December 2026.

**What remains:** fix each link (gate the feature-dependent ones with
`cfg_attr(feature = …)` or name the item in plain code), and add a CI step
that runs `cargo doc --no-deps` with `-D warnings` for the library crates
([CW-85](#cw-85)).

**Done when:** the two commands above pass, and CI runs them.

<a id="cw-153"></a>

### Check each compatibility rule in one place (CW-153)

**Kind:** Cleanup (with behaviour risk). **Area:** Core (`lib` definition
compiler, matcher and engine). **Priority:** Medium. **Effort:** Medium.

The compiler (`lib/src/definition/compile/*`), the matcher
(`lib/src/definition/compatibility.rs`) and the engine each check some of
the same compatibility rules, and the copies already differ (review 4, lib
D1). A user can get a different answer, or a different message, depending on
which check point refuses first.

**Evidence:**

| Rule | Compiler | Matcher (`definition/compatibility.rs`) | Engine |
|---|---|---|---|
| Starting state through a relay (M1.d) | `compile/inputs.rs:212` `gives_starting_state` | `:987` `broken_relay` | `graph/engine/controller/compatibility.rs:210` `broken_relay`, `:270` `check_relay_subscribers` |
| One subscriber per QoS channel (R6) | `compile/inputs.rs` | `subscribers` | – |
| Persistent store (M1.h), identity (M1.l), secrets (M1.k) | `compile/slots.rs`, `compile/recovery.rs`, `compile/values.rs` | the matcher's M1 checks | – |
| Application component scope (R3) | `compile.rs` | `management/creation.rs` | `application/constructor.rs` |

The three M1.d copies decide differently whether a producer that lists no
starting state gives one on a state lane (`claims.provides`,
`lists_starting_state`, and the factory's kind capabilities along a relay
only). The R6 and R3 messages differ between copies. (Rule IDs here only
name the rows; [CW-147](#cw-147) removes them from messages.)

**What remains:** keep the matcher as the one place for these rules; the
compiler keeps only structural errors (unknown names, wrong section,
malformed values) and relies on the matcher, which `seed.rs` and
`runtime/prepare.rs` already run after it; the engine's bind-time relay
check calls the matcher's function over a view of the live graph.

**Done when:** each rule has one implementation, and a test per rule shows
the same refusal and message at configuration, creation and bind time.

<a id="cw-154"></a>

### Remove the duplicate helpers found by review 4 (CW-154)

**Kind:** Cleanup (duplication). **Area:** Core (`lib`), contracts, plugin
SDK, Host SDK, test components, plugin tests. **Priority:** Medium.
**Effort:** Medium.

The graph-definition work added parallel copies instead of extending what
existed (review 4, 12 December 2026; each copy re-checked at `dac11b50a`):

1. **Four ways to test a factory's declaration.** The SDK helper
   (`components/plugin-sdk/src/testing/declaration.rs`, `KindDeclarations`);
   a second helper, `components/reactions/testing/declaration.rs`, in a
   folder that is not a crate, included by the reaction crates through
   `#[path = "../../../testing/declaration.rs"]` (11 files, for example
   `components/reactions/http/src/tests/declaration.rs:6`), which
   `components/AGENTS.md` forbids; nine per-source `declared()` copies
   (`components/sources/{grpc,http,otel,mock,mysql,postgres,sqlite}/src/tests/declaration.rs`,
   `sources/bridge/src/tests.rs`, `sources/counter/src/tests.rs`); and
   `declared_fingerprints`/`change_class` in `plugin-sdk/src/testing.rs`.
   Keep `KindDeclarations`, move `assert_lists`, `assert_claims`,
   `assert_refused`, `assert_changes` and `with_inputs` into it, delete the
   rest, and point `components/reactions/STANDARD.md` and `components/sources/STANDARD.md` at it.
2. **Declaration and kind-list helpers in both the SDK and contracts.**
   `plugin-sdk/src/wire.rs:373-440` (`volatile_outputs`,
   `source_declaration`, `kind_lists::volatile_source`,
   `volatile_continuous_model`) repeat
   `KindCapabilities::origin_outputs` and `InstanceDeclaration::origin_outputs`
   in contracts. Keep the contracts pair; the SDK delegates or drops its
   copies.
3. **Two results views:** `components/testing/src/results_view.rs` and
   `lib/src/test_support/results.rs`. Keep one view-state model where both
   lib's tests and the test plugin can use it.
4. **Three in-memory index providers:** `core/src/graph/indexes.rs:291`
   (`InMemoryIndexProvider`), `components/host-sdk/src/management/memory.rs:24`
   (`ArchivedMemoryIndexProvider`) and `lib/src/graph/query/pipeline.rs:33`
   (`MemoryQueryProvider`). Keep core's, with archive and checkpoint-store
   options.
5. **Placeholder walkers over `ConfigurationValue`:**
   `graph/engine/update_plan.rs:286` (`stored_value`),
   `definition/compile/values.rs:509` (`placeholders`),
   `graph/engine/specification.rs:1843` (`mask`) and `refused_for_build`;
   18 production match sites for `ConfigurationValue::Array(` against 3 at
   the cleanup baseline. One method on `ConfigurationValue` plus a visitor.
6. **Reference words and JSON pointers:** the `${env:NAME:-default}` body
   parse twice (`compile/values.rs`, `management/references.rs`), the
   reference words as string literals in five files beside
   `REFERENCE_WORDS`, and pointer escaping in three places
   (`management/references.rs:884,889`, `definition/error.rs`,
   `components/contracts/src/definition.rs`). Constants, one parser, one
   pointer helper in contracts (which also fixes [CW-158](#cw-158)'s
   layering item).
7. **Bridge kind constants** defined again in
   `lib/src/definition/compile/isolation.rs:27-29` beside
   `bridge-common/src/lib.rs`. Move them to contracts and re-export.
8. **Copied test helpers in the management tests:** `converged`,
   `definition`, `components` and `locations` in both
   `lib/tests/management/apply_definition.rs` and `host_components.rs`, and
   `struct Unprotected` in `apply_definition.rs:284` and
   `reconciliation_order.rs:500`; the copies already differ. Move them to
   `lib/tests/support/definition.rs`.
9. **The Host SDK's query construction path repeats the query plugin's
   defaults:** `components/host-sdk/src/plugins/factory/query.rs`
   (`AssignedQueryConfig`, `bind_query_authoring`) translates DrasiLib's
   `QueryConfig` and restates `language`, `outboxCapacity`, `recovery`,
   `publication` and `resetConfiguration` (compare
   `components/continuous-models/query/src/lib.rs`). Take them from the
   plugin.
10. **A SHA-256-to-UUID derivation** in
    `components/instance-host/src/isolation.rs:442` (`request_id`) repeats
    `core-types/src/component_identity.rs` (`from_digest`) without the
    version bits.

**Done when:** each copy is removed or recorded as a deliberate difference,
`rg '#\[path' components --glob '!components/legacy/**'` finds no plugin
test include, and the existing tests pass.

<a id="cw-155"></a>

### Remove compatibility leftovers and dead paths (CW-155)

**Kind:** Cleanup. **Area:** Core (`lib`), contracts, plugin SDK.
**Priority:** Medium. **Effort:** Small to medium.

There are no users, so nothing is kept "for compatibility". These remain:

- **`bootstrap_timeout_ms`** is "Accepted for compatibility; DrasiLib no
  longer reads it" (`lib/src/config/schema.rs:275`,
  `lib/src/builder.rs:1330-1356` `with_bootstrap_timeout_ms`, `README.md:350`
  and `:1488`) and is still copied through the configuration conversions.
  Remove it; the key is then refused as unknown.
- **`query_results`** (`lib/src/query_results.rs`) is only a re-export and
  `DEFAULT_OUTBOX_CAPACITY`, but `lib/README.md:61` and `lib/AGENTS.md:16`
  still describe "snapshot/outbox response and stream types" there. Move the
  constant to `config`, drop the module and correct both documents.
- **Four "what is my configuration" APIs:** `DrasiLib::config()`,
  `current_config()` (`lib_core.rs:1102`), `snapshot_configuration()`
  (`lib_core.rs:1167`, whose doc at `:1135` still offers it for
  "Migration") and `desired_configuration()`/`export_definition()`. Keep
  `config()` and the management views; remove the other two or reduce them
  to inspection.
- **`StoredFingerprints`**, a `#[allow(dead_code)]` schema-only mirror of
  `Fingerprints` (`components/contracts/src/configuration_change.rs:433`).
  Derive the schema on `Fingerprints`.
- **A public test builder that panics:** `with_reference`
  (`components/contracts/src/resources/providers.rs:76`) panics on an
  invalid ID under an `INVARIANT` comment that is not an invariant. Make it
  test support or take a `ResourceId`.
- **A removal that keeps state.** Removing a component always erases
  (`90827ed60`), but `DisposeReason::validate`
  (`components/contracts/src/component/lifecycle.rs:58`) still accepts
  `(Removal, Preserve)`, and `DISPOSE_MATRIX`
  (`components/plugin-sdk/src/testing.rs:61`) makes every plugin handle it.
  Refuse it and drop it from the matrix (check first that
  `lib/src/graph/engine/controller/reconcile/execute.rs:370` never sends it
  for a removal).
- **`DependencyStoppedError`** is defined (`lib/src/error.rs`) and never
  constructed.

**Done when:** each item is removed or corrected, and `rg -i 'for compatibility|migration' lib/src lib/README.md`
finds no claim of a compatibility path.

<a id="cw-156"></a>

### Keep typed causes in definition and isolation errors (CW-156)

**Kind:** Bug (error handling). **Area:** Core (`lib`), instance host.
**Priority:** Medium. **Effort:** Small.

- **A start refusal flattens typed issues into a string.**
  `lib/src/management/creation.rs:47` collects `DefinitionIssue`s and
  returns `anyhow::ensure!(…, "{}", problems.join("; "))`; the builder wraps
  it as `InvalidConfig`, so a caller cannot downcast to `DefinitionError` or
  read issue locations. The same refusal raised by the compiler comes back
  as `DefinitionError`. Return `DefinitionError`.
- **"invalid graph definition" is printed twice.** `DefinitionError`'s
  `Display` starts with it (`lib/src/definition/error.rs:96`), and
  `lib/src/builder.rs:225` and `lib/src/management.rs:928` prefix it again.
  One helper that uses `error.to_string()`.
- **Dropped causes:** `lib/src/lib_core.rs:290` formats the
  `ComponentName` error into `invalid_config` without `.with_cause`;
  `components/instance-host/src/isolation.rs:337,362` map control-request
  errors to `Failure::Unavailable` and drop them, and `Failure::Refused(String)`
  flattens the rest, so the retry log cannot say why.

**Done when:** each error keeps its source (tests downcast to the typed
cause and check the message appears once).

<a id="cw-157"></a>

### Remove specification section numbers, backlog IDs and leftover names from code and documents (CW-157)

**Kind:** Cleanup. **Area:** Core (`lib`), components, documents.
**Priority:** Medium. **Effort:** Medium (mostly mechanical).

The cleanup removed plan and design tags once; they came back with the
graph-definition work (review 4).

- **Section numbers of a specification that is not in drasi-core** (the
  coordinator's `docs/graph-definition/*.md`, where "7.2" names a different
  section in each document): about 336 references in `lib/src` and 234 in
  `components/` ("(5.5)", "(spec 7.3)", "decided 10 December 2026"), in
  comments, crate READMEs, guides (`components/sources/STANDARD.md`,
  `components/continuous-models/STANDARD.md`), `lib/AGENTS.md` and the corpus README. Find
  them with `rg '\(spec [0-9]|\([0-9]\.[0-9]+[,)]|decided [0-9]+ December'`.
  Keep the rule in words. Rule IDs in comments go too ([CW-147](#cw-147)
  covers messages).
- **Backlog IDs in user-visible errors:** "(CW-95)" and "(CW-94)" in
  `lib/src/management/runtime/apply.rs:202,245`, and in doc comments at
  `runtime/apply.rs:255`, `runtime/hosted.rs:302` and
  `management/apply.rs:1009`.
- **"reader" and "consumer" for a subscriber** (decided 9 December 2026,
  D5): the published fields were renamed, but identifiers, messages and
  comments remain, for example `component \`{reader}\`` in
  `lib/src/management/runtime/update_planning.rs:1434`, `lib/src/graph/recovery/producer_progress.rs`,
  `lib/src/graph/bootstrap/provider.rs`, and the test
  `a_reset_erases_the_components_own_state_and_its_reader_follows_on`
  (`lib/tests/management/reset.rs:355`). "Reader" stays only for snapshot
  reads (`OutputReaders`, `SnapshotReader`, `snapshots.maxReaders`).
- **Stale names and history:** `components/continuous-models/query/README.md:146`
  runs the removed `consumer_recovery::` tests;
  `docs/reference/managed-configuration.md:474` names
  `resource_construction_timeout_secs` (the setting is
  `resourceConstructionTimeoutMs`), and `:408` and `:569` are history;
  `components/PLUGINS.md` omits `drasi.test/results-view`;
  `components/plugin-architecture.md:127` and
  `continuous-models/STANDARD.md:14` link
  `bootstrap/STANDARD.md` (the folder is `bootstrap/`);
  the definition corpus documents carry history and false claims
  (`components/host-sdk/tests/definition_corpus/documents/README.md`
  "the seeds predate the specification…", "sink objects" in the
  `developer-guide/stockroom.*.yaml` headers, `http-sink`/`sse-sink` and
  `maxRetries 0` in `stockroom.live.yaml`/`stockroom.plugins.yaml`, "no
  longer exist" notes in the drasi-server copies).
- **A doc comment attached to the wrong item:**
  `lib/src/graph/engine/specification.rs` (the doc of `kind_admits` runs
  into the `CreationCheck` trait's, and `kind_admits` has none).
- **A "pinned" test that pins nothing:**
  `core-types/src/component_identity.rs:346-348` compares
  `ComponentId::predictable(fields)` with itself; compare with a literal
  UUID.
- **The Host SDK test suite named `migration`**
  (`components/host-sdk/tests/migration/`) tests configuration changes, not
  migration; rename it (for example `reconfiguration`) with its nextest
  filters.

**Done when:** the search commands above find only the kept snapshot-read
uses, the links resolve, and the pinned test compares with a literal.

<a id="cw-158"></a>

### Split oversized files and keep the graph engine independent of configuration management (CW-158)

**Kind:** Cleanup (structure). **Area:** Core (`lib`). **Priority:** Medium.
**Effort:** Medium.

- **Production files over the 1,500-line limit** (review 2, R2S-09):
  `lib/src/definition/compile.rs` (2,072 lines),
  `definition/compatibility.rs` (2,072), `graph/engine/specification.rs`
  (1,904), `definition/export.rs` (1,864),
  `management/runtime/update_planning.rs` (1,779; `plan_updates` and
  `cascade_rebuilds` are about 300 lines each) and
  `definition/compile/inputs.rs` (1,737). [CW-153](#cw-153) and
  [CW-154](#cw-154) shrink several of them first.
- **The graph engine depends on configuration management:**
  `graph/engine/specification.rs:1823,1860,1894` and
  `graph/engine/update_plan.rs:255,298` call
  `crate::management::references::escape`, and
  `graph/component/factories.rs:35` registers
  `management::ConfigurationChangesSourceFactory` in the standard factory
  registry. Move the pointer helper out ([CW-154](#cw-154) item 6) and let
  management register its factory.
- **`lib/AGENTS.md` is a design narrative** (67 KB; nine bullets over 1,500
  characters). Cut each bullet to its rule and move the behaviour into
  `docs/reference/managed-configuration.md`.

**Done when:** no production file in `lib/src` is over 1,500 lines without
a recorded reason, `graph/` has no `crate::management` use, and
`lib/AGENTS.md` holds rules only.

<a id="cw-134"></a>

### Refresh the books and guides after the code work settles (CW-134)

**Kind:** Documentation. **Area:** Maintainers guide, plugin, reaction and
continuous model guides, architecture documents.
**Priority:** Medium. **Effort:** Medium.

The books and guides are refreshed once, after the code work in this
section and the plugin harness ([DX-11](#dx-11)) are done, instead of after
each change. Until then they can describe code that has since changed. The
developer guide is current: its starter and compiled examples pass
`check_book.py --test --network`, CI runs that check again, and
`check_code_names.py` covers the starter.

**What remains:**

- Bring the maintainers guide, the plugin, reaction and continuous model guides
  and the architecture documents in line with the code.
- Fold in the guide parts of [CW-73](#cw-73).
- Known stale guide statements after the cleanup pass (the reports in the
  coordinator's `docs/review-2/` folder list every line):
  `DependencyStoppedError` (maintainers guide: a start against a stopped
  query is blocked and waits instead); "a plain
  `anyhow::Error` becomes a terminal failure" (now the shared retry rule);
  `spawn_owned_worker` (now crate-private; plugins use
  `spawn_owned_component_worker` or `spawn_owned_scoped_worker`);
  `ProfilingConfig`; `drasi_network_common::diag!` and
  `drasi_network_common::update::BoundaryPlanner` in `components/sources/STANDARD.md`;
  links to `src/computation/v1/query_{recovery,delivery}.rs` (now
  `query_fixture/`) and `src/queries/output_state.rs` (now
  `src/query_results.rs`); the extension
  plumbing in `components/bootstrap/STANDARD.md`; and the DrasiLib integration
  test file names (now `lib/tests/<area>/main.rs`).
- Known stale statements after review 3 (the Wave N, O and P reports in the
  coordinator's `docs/review-3/` list every line; line numbers are as of
  those reports):
  - `docs/reference/pipe-qos.md:265-267` describes a runner retry
    policy ("at most 32 attempts per operation per call and at most 60
    seconds between attempts"). The delivery runner has no retry policy now:
    each delivery is one attempt and the graph retries with backoff
    (decision 1).
  - `components/reactions/STANDARD.md:101,127-128`:
    `drasi_network_common::retry` and in-reaction retries with
    `retryBudgetMs` (now `outcome::InputOutcome` and one attempt).
  - `docs/reference/middleware-model.md` and
    `transaction-model.md`: snake_case middleware keys and the
    `parse_json` kind.
  - The old test target `computation_time_merge` in
    `time-merge.md`, and
    `drasi_computation_plugin_providers_v1` in
    `components/plugin-architecture.md:147`.
  - Maintainers guide links to `mod.rs` files that are now `<module>.rs`
    (`runtime`, `management`, `temporal_retractions`, contracts'
    `telemetry`) and to `qos_subscription_tests.rs` (now
    `lib/src/graph/engine/tests.rs`).
  - Worth adding: `GraphError::Internal` beside `Topology` and the `sync`
    helpers (`get_mut_*`, `into_inner_recover`, `lock_recover_marking`;
    recovery does not log) in the maintainers guide's error chapter;
    `DescriptionError` for `ComponentDescription::validate`;
    `own_component_blocking_worker`, `StopRequest::aborted`,
    `SnapshotWorker::cleanup_retries` and `reconnect::Pacing` in the worker
    sections of the developer guide and `components/sources/STANDARD.md`.
- **Docs layout.** Move the repository-wide documents, this backlog among
  them, out of `lib/docs/` into `docs/` with topic names, without the
  `computation-graph-` prefix. Delete `componentgraph-vs-computationgraph.md`
  (a comparison with the retired model, for users who do not exist; see
  [CW-73](#cw-73)), and move the GPU cluster demo
  runbook out of the core repository's `docs/`.
- **Generated configuration tables.** The 13 CONFIGURATION files use 8
  different table layouts, and every row repeats metadata the plugin already
  publishes in `ConfigDefinition`. Generate the reference tables from
  `configuration_schema()` (an `xtask config-docs` command writing between
  markers), with a CI check that fails when a table is out of date. Prose
  stays hand-written. Continuous models and bootstrap providers get CONFIGURATION
  files too ([Source X-09](#source-x-09)).

**Done when:** every guide matches the code and the book check passes.

## Testing and qualification

The work below improves what the existing tests prove and makes sure they
actually run, rather than adding test count. Recovery, wire-format, shared
semantic, browser and packaging tests protect different contracts, and backend,
Tokio-flavor and static/loaded permutations are not automatically redundant. A
passing run is not proof that a test asserts the right thing.

### Priorities and work ownership

| Priority | Work | Benefit | Effort |
|---|---|---|---|
| 1 | [Remaining intermittent tests](#cw-124) | Rules out lost or duplicated output in the last load-sensitive tests | Small |
| 1 | [Standard plugin test harness](#dx-11) | Every plugin proves its lifecycle, declared capabilities and crash recovery, linked and loaded | Large |
| 1 | [Production-path credential tests](#cw-83) | Covers Key Vault/Azure identity request and error paths that no test exercises today | Medium |
| 1 | [Run existing suites in CI](#cw-85) | More real coverage without writing new tests | Medium |
| 1 | [Honest Server test runners](../../../drasi-server/docs/remaining-work.md#sw-22) (Server) | Stops misleading "all tests passed" results | Small-medium |
| 2 | [Shared scenario backend wiring](#cw-89), [delta assertions](#cw-77), [tutorial result oracles](../../../drasi-server/docs/remaining-work.md#sw-23) (Server) | Catches output and storage regressions | Medium |
| 2 | [Build and fixture cost](#cw-87), [asynchronous reliability](#cw-37) | Potentially the largest speed gain | Medium-large; measure first |

Keep each change independently reviewable. Measure build and database phases
before pooling fixtures or relaxing test serialization.

### Test quality, selection and evidence

<a id="cw-124"></a>

### Fix the tests that fail intermittently (CW-124)

**Kind:** Test reliability (two may be product bugs). **Area:** Core graph,
Host SDK, instance host, database plugins. **Priority:** Medium.
**Effort:** Medium.

**Done** (December 2026): every test this entry and [CW-37](#cw-37) listed now
waits on progress or completion instead of a wall-clock bound, and passed at
least 30 runs under heavy machine load. The `ci` nextest profile retries no
test. One cause was a product defect:

- **SQL Server source** (`9b1e9aff1`): a capture instance replaced between the
  poll's catalog read and its retention read was reported as
  `PositionUnavailable` instead of `SchemaChanged`. The poll and the retention
  check now re-read the catalog before reporting a position failure
  (`components/mssql-common/src/capture/paging.rs`).
- **Plugin staging** (`83443ae53`): `build-test-plugins.sh` and
  `xtask build-plugins` copied a rebuilt plugin library over the old file. On
  macOS a process that then loads the changed file is killed ("Code Signature
  Invalid"), which was the `paired_crash` SIGKILL. Both now stage the file and
  rename it into place.

The other causes were in the tests: connecting before the subscriber finished
starting, reading results as soon as a checkpoint appeared, arming a fault
after an unordered commit, dropping an input while a subscriber was stopped,
test recorders that lost, repeated or half-wrote their last envelope at a
crash, and wall-clock bounds.

**What remains:**

- `components::schema_reader_current_thread` and `_multi_thread`
  (`components/host-sdk/tests/sqlite_components/`): the first `source.stop`
  sometimes fails with "SQLite worker did not stop within its deadline; retry
  Stop" (5 s), about 1 in 100 runs. Cause unknown; may be a product defect in
  the SQLite source's worker stop.
- `replace_reaction_at_safe_boundary` (`drasi-lib`) has the single-hop form of
  the race fixed in `sustained_multihop_churn`: the old reaction can be
  released before the middle node forwards its queued input, which the edge
  then drops while the subscriber is stopped. Release it only after a probe
  input has passed, as in `a2bec6471`.
- Under extreme load (load average above 50) graph starts in
  `sqlite_components` exceed the tests' 30 s start limit and many tests fail
  together. Running all 30 `mysql_components` tests in parallel overloads a
  10-core machine; the Makefile runs that suite one test at a time.

Found since (10 to 13 December 2026; each needs a reproduction under
`cargo nextest run --no-fail-fast` repeated with `--retries 0`, and a cause):

- `migration_crash_recovers_without_loss_or_duplication`
  (`components/host-sdk/tests/migration/crash.rs`): the worker process
  segfaults on its deliberate exit, about 1 run in 6; it predates the
  compatibility work. On 13 December 2026 it failed 6 of 6 runs at
  `9682b3cbf` and 5 of 6 at `fb08e93d0` (macOS). A crash on exit may be a product defect (a plugin
  library or runtime torn down while threads run); find out before treating
  it as a test problem.
- `a_rebuild_in_the_parent_cascades_into_a_child`
  (`components/instance-host/tests/processes.rs`): fails about 1 run in 10,
  on the base commit as well.
- `application_query_declared_before_its_source_activates_without_readdition`
  (`lib-integration-tests/tests/application_host.rs`): "start resolved
  waiting query" under load; passes 5 of 5 alone.
- `partial_feedback_and_a_reconnect_filter_queued_duplicates`
  (`components/sources/postgres/tests/live_transactions/subscribers.rs`,
  PostgreSQL container): times out on the RocksDB memory budget. Not yet
  compared with the base commit.
- The `drasi-bridge-common` tests fail when run alone ("logging extension
  refused") and pass in the workspace run, so they depend on another test
  binary's set-up (`cargo nextest run -p drasi-bridge-common`).
  **Unverified** for this entry: not re-run.
- `require_without_a_ca_verifies_the_server_certificate`
  (`components/mysql-common/src/capture/connection/tests.rs`) fails on one
  macOS machine: it takes 11 s, and loading the system roots in-process
  returns none, while a standalone `load_native_certs` takes 90 ms. It passed
  there on 10 December; the code did not change. Environment-dependent
  (keychain access); make the test say so when no system roots load, rather
  than fail.
- The definition corpus case for `gpu-cluster-lab/embedded.yaml`
  (`every_variant_there_and_back_gpu_cluster_lab`) takes about 160 s alone
  (240 to 260 s on a loaded 18-core Mac on 13 December, with the lab's
  current graph) and runs as its own test with a 600 s budget (`.config/nextest.toml:52-54`,
  `components/host-sdk/tests/definition_corpus/reconcile.rs:38`). Find what
  makes it slow (it is the largest document) before raising budgets again.
- Seen before 12 December and not in the full runs of 12 and 13 December,
  so possibly fixed; watch: corpus "loss authorization only permits complete
  domain removal" (a rename with an `id` moved back,
  `lib/src/management/transitions.rs:72`), "conflicting component lifecycle
  operation is still in progress" in corpus shards and
  `the_source_is_restarted_and_replaced`, `a_rename_without_id_starts_anew`,
  and `a_recorder_is_restarted_and_replaced` on a memory store missing one
  change in about 2 of 24 runs (`components/host-sdk/tests/migration/cases.rs`);
  the last would be a lost change if it recurs.

**Behaviours found, for an owner decision:**

- A query publishes an input's checkpoint slightly before that input's result
  rows are readable, so a reader that waits for the checkpoint can still see
  the previous results.
- Replacing a component dropped input that arrived during the swap, because
  its input edge was switched off while the old object stopped. A
  reconciliation now keeps the volatile input edges of a component it
  restarts or replaces on until it starts again (compare [CW-123](#cw-123)
  for re-reading producers).

**Done when:** the remaining tests pass reliably under `make test`, and
each product defect found on the way has its own entry or fix.

<a id="cw-83"></a>

#### Test real credential-provider behavior instead of copied implementations (CW-83)

**Kind:** Test-quality defect. **Area:** Core identity and secret stores.
**Priority:** High when the providers are ported ([CW-118](#cw-118)).
**Effort:** Medium.

The legacy Azure Key Vault secret store and Azure identity provider are retired
until ported; their tests had the defects below, which the ports must not
carry over. The Azure Key Vault secret store's unit tests did not test the
production code.
They exercise a test-only `TestableProvider` that re-implements the URL
building, request, status handling and JSON parsing of
`AzureKeyVaultSecretStoreProvider::get_secret`. A bug introduced in the real
`get_secret` (for example, dropping `urlencoding::encode` or treating a 403 as
success) would not fail any test.

**What remains:**

- Rewrite the six wiremock tests (`test_get_secret_success`,
  `test_get_secret_404_not_found`, `test_get_secret_403_forbidden`,
  `test_get_secret_null_value`, `test_get_secret_malformed_json`,
  `test_url_encoding_prevents_path_traversal`) to construct the real
  `AzureKeyVaultSecretStoreProvider` with a fake `TokenCredential` and the mock
  server's URL. This needs a test-only (`#[cfg(test)]`) constructor, because
  `validate_vault_url` correctly rejects non-HTTPS, non-Azure hosts. Keep the
  existing URL-validation tests and do not relax the validation.
- Assert what the provider sends: the requested token scope, the
  `Authorization: Bearer <token>` header, the exact path and `api-version`
  query, and that the mock was matched exactly once (`.expect(1)`).
- Fix the path-traversal test. It mounts a 404 response for the escaped path
  and then checks the error mentions "404", but wiremock also returns 404 for
  an unmatched request, so the test passes even if the escaped path is never
  requested. Example: `get_secret("../certificates/cert")` must be observed as
  `GET /secrets/..%2Fcertificates%2Fcert?api-version=7.4`, with the mock
  verified as matched.
- Delete `TestableProvider` once the replacements pass.
- In the Azure identity provider, `test_with_workload_identity_creates_provider`
  discards the constructor result (`let _result = ...`) and proves only that it
  does not panic. Make it assert the expected `Ok`/`Err` for a controlled
  environment. The scope tests check only the stored `scope` field; add a test
  with a fake credential showing that `get_credentials` requests the
  `CredentialContext` `scope` override (or the default) and returns the
  expected username and token. Keep the existing Send/Sync and trait-object
  compile checks.

**Evidence:** production path
`drasi-core/components/legacy/secret_stores/azure-keyvault/src/lib.rs:184-226`;
`TestableProvider` at `:285-333`; copied-path tests at `:458-569`; live test
(checks only a nonempty value) at `:570-593`. Identity:
`drasi-core/components/legacy/identity/azure/src/provider.rs:134-150` (scope
override), `:194-199` (discarded result), `:238-260` (field-only scope tests).

**Done when:** in the ported providers, each scenario runs through the
production secret and credential requests; a deliberate change to the production request path, header
or status handling fails a test; and no copied provider implementation remains.

<a id="cw-85"></a>

#### Bind existing suites to explicit CI gates (CW-85)

**Kind:** CI selection gaps. **Area:** Core, Learning, test-infra and CI.
**Priority:** High. **Effort:** Medium.

Several existing test suites are never run by any pull-request workflow, so they
can break silently. Core's main Rust selection is in good shape: `make test`
(called from `drasi-core/.github/workflows/test.yml`) runs the whole workspace
plus every Host SDK target with `test-support,registry,fetcher,watcher`; a
features job covers `--no-default-features` middleware/backend combinations and
`parallel_solver`; `test-integration.yml` discovers container-backed ignored
tests; `test-ffi.yml` runs the Host SDK on Linux, macOS and Windows; and the
developer book check runs in `test.yml`. The gaps are elsewhere.

**What remains:**

| Repository | Suite not run in CI | Evidence |
|---|---|---|
| Core | Node test `xtask/src/bin/runtime-architecture/report.test.cjs`. (The Python tests of the CI tooling do run: `ci/test_plugin_dependencies.py` in `make check-plugin-dependencies`, `ci/test_install_protoc.py` in the setup-protoc action.) | Nothing references it (`grep` of `drasi-core/.github`, `Makefile`, `xtask`). |
| Core | SQL Server plugin tests and cross-OS network peers. They need explicit credentials or prebuilt peers, so the integration-matrix discovery deliberately skips files that read `DRASI_MSSQL_TEST_MODE` or `DRASI_NETWORK_CONTAINER`. | `drasi-core/xtask/src/integration_matrix.rs:59-70`; `make test-mssql-plugins` at `drasi-core/Makefile:90-92`. Needs a declared environment job (scheduled or manual) that reports "not run" rather than passing. |
| Core | Container tests whose source text does not name their fixture. Discovery searches for `#[ignore` together with `testcontainers`, `shared_tests::databases`, `redis_helpers`, `k3s_helpers` or `"podman"`. The 243 ignore reasons use more than 12 phrasings, and 4 give none. Start every reason with a tag (`container:<image>`, `plugins:<build>`, `network:<service>`, `manual:<why>`), build the matrix from the tags, and add a test that every `#[ignore]` has a known tag. | `drasi-core/xtask/src/integration_matrix.rs:225-237`. Wave D's shared fixtures briefly dropped the PostgreSQL and MySQL live suites from discovery (fixed in `54a4c0ef`). |
| Core | Generated files. `lib/docs/runtime-architecture.{md,html,json}` and `runtime-dependencies.csv` (13.4 MB) are committed but checked only by hand (`runtime-architecture -- --check`); `typespec/core-types.tsp` is maintained by hand beside the `openapi` schemas. Add the check to CI or generate the files there; generate the TypeSpec file from the schemas, or drop it. | Two gates in a row found the artifacts stale. |
| Core | The standalone examples (`examples/`, after the cleanup pass gathers them into one folder) are not built by CI. | No workflow builds them. |
| Core | `drasi-mysql-common`'s container tests (`#[ignore]` unit tests under `src/`). | The integration matrix scans only `tests/` targets (`xtask/src/integration_matrix.rs`). |
| Learning | Deterministic tutorial tests: `tutorials/*/scripts/test_demo.py` (6 tutorials), `tutorials/sse-cli/tests/test_{build,cli}.py` and the SSE CLI's `cargo test`, and the shared `scripts/test_{local_build,graph_view,webhook_receiver}.py`. The repository has no pull-request workflow. | Its only workflow, `learning-drasi-server/.github/workflows/release-tutorials.yml:17-22`, is started by hand and packages the tutorials for a release. |
| test-infra | Rust unit tests for `e2e-test-framework` and `data-tools/arn`. PR workflows only build images (`build.yml`) and run clippy/fmt (`lint.yml`). The recovery-comparison Python tests run only in the manual `e2e-building-comfort-completion.yml`. | `test-infra/.github/workflows/build.yml:17-31,85-87`, `lint.yml:17-28`, `e2e-building-comfort-completion.yml:3-4,55-59`. |

**Before merging this branch to `main`:**

- `drasi-core/.github/workflows/ci-lint.yml:10-11` adds a TEMPORARY trigger
  for the recovery branch; remove it. Its clippy command lacks the
  `drasi-source-salesforce/dynamic-plugin` feature that `main` checks, because
  this branch has no Salesforce source: add the feature back (keeping
  `--locked`) only with a port of that source ([CW-44](#cw-44)).
- Bring across `main`'s changes that this branch lacks ([CW-172](#cw-172)).
- PR #1034 was merged while its Rust Lint checks failed; lint is not a
  required check. Formatting and clippy now pass locally on the branch head.
  **Unverified:** the FFI (Linux, macOS, Windows) and unit-test workflow
  results for the current head; no workflow run on the branch was found.
  Run them, and consider making lint a required check.

Example of the gap: a change that breaks
`learning-drasi-server/tutorials/building-comfort/scripts/verify_demo.py`'s
arithmetic is caught by its `test_demo.py`, but no workflow runs that file, so
the PR stays green.

Notes for implementation:

- Run each tutorial's tests in its own process (`python3 -m unittest discover
  -s tutorials/<name>/scripts -p 'test_*.py'`); the directories reuse module
  names.
- Keep the agent evaluation as supplementary evidence, not the only tutorial
  gate.
- Release-level checks for [CW-69](#cw-69) and
  [CW-73](#cw-73) (downstream compilation, package/docs builds, publication
  metadata) are owned by those entries. The nightly `release-plz` dry run
  (`drasi-core/.github/workflows/nightly.yml:42-60`) already performs semver
  checks.
- Changed recovery/ownership code still needs its deterministic fault and
  crash-parent tests on the PR; do not move all recovery coverage to nightly.

**Done when:** each suite above has an owning workflow with an explicit
selector, its environment prerequisites are declared, and a skipped or
unavailable prerequisite is reported as not run rather than as a pass.

### Test reliability and execution cost

<a id="cw-37"></a>

#### Make asynchronous tests reliable (CW-37)

**Kind:** Test-infrastructure improvement. **Area:** Core and CI.
**Priority:** Medium. **Effort:** Medium to large.

`make test`, the features job, the FFI job and coverage now run under
cargo-nextest: one process per test, in parallel
([`.config/nextest.toml`](../../.config/nextest.toml)). Process isolation removed
the process-global conflicts (environment variables, the `log` logger, plugin
callbacks) that the earlier `--test-threads=1` run guarded against. One
group remains: the Garnet tests that start Redis containers, run one at a
time.

**Done** (December 2026, with [CW-124](#cw-124)): the tests the `ci` profile
retried, the serialized responsiveness tests and the log reaction test that
relied on another test's logger now wait on progress or set up their own
state. The profile has no retries, no `default-filter` and no
`wall-clock-bounds` group, and `make test-libtest` is removed.

**What remains:**

- The Garnet tests that start Redis containers
  (`drasi-core/components/indexes/garnet`): concurrent Podman starts collided
  on a host port. The `redis-containers` group runs them one at a time and has
  not yet run in a full suite. Confirm it, or mark them `#[ignore]` for
  `test-integration.yml`, or share one container across processes, rather
  than start about 160 containers per run.
- Confirm the setup on a quiet machine: run `make test` at least three times
  and `NEXTEST_PROFILE=ci make test` once, run `make test-dynamic-plugins`
  (now also on nextest), check that the `redis-containers`
  group behaves as intended, and compare the time with
  the serial run (about 44 minutes). Watch the first CI runs of `test.yml`,
  `test-ffi.yml` (including Windows) and `coverage.yaml`, which now use
  nextest.
- Replace fixed sleeps that stand in for "processing finished" with explicit
  completion signals. The existing `QueryTestControl`
  (`drasi-core/lib/src/test_support.rs`) and its use in
  `drasi-core/lib-integration-tests/tests/future_notification_dedup.rs` show the
  pattern: fixed logical input times and explicit before-due/due checks instead
  of wall-clock waits. Negative observation windows ("nothing arrives within N
  ms") and external watchdogs are legitimate and must not be removed blindly.
- Unverified: replace any remaining tests that depend on the real calendar date
  with a controlled clock. None were re-identified during this review.

Example: `grep -rn "tokio::time::sleep\|thread::sleep"` over
`drasi-core/lib/tests`, `drasi-core/lib-integration-tests` and
`drasi-core/components/host-sdk/tests` finds 134 call sites; each needs to be
classified as either a completion wait (replace) or a deliberate negative
window/watchdog (keep).

**Evidence:** `drasi-core/.config/nextest.toml`; `drasi-core/Makefile`
(`test`, `test-serial`);
`drasi-core/.github/workflows/test.yml`.

**Done when:** a parallel CI run passes reliably on both Tokio runtime flavors,
serialized execution is limited to tests with a documented shared resource, and
no assertion was weakened or timeout inflated to get there. Fixture cost and
duplicate execution are tracked in [CW-87](#cw-87) and [CW-86](#cw-86).

<a id="cw-87"></a>

#### Measure and reduce build churn and fixture overhead (CW-87)

**Kind:** Testing-cost improvement. **Area:** Core and CI.
**Priority:** Medium. **Effort:** Medium-large.

**Cleanup pass (done):** Wave 0 (see below).

Most of the time in a full local Core test run goes into repeated compilation
and per-test database containers, not test bodies. Reducing that needs
measurement first; unsafe fixture sharing can hide cleanup and restart defects.

A recorded local run (shared target directory, serial builds) gave these
figures. Unverified: the logs are not checked in, so the numbers cannot be
re-derived from the repository.

| Phase | Cargo build time | Summed test-target time |
|---|---:|---:|
| Core workspace | 464 s | 794 s |
| Runtime-matrix discovery (listing only) | 2,862 s | — |
| Runtime-matrix execution | 52 s | 2,221 s |
| Host SDK complete run | 226 s | 1,332 s |

In that run, discovery compiled `drasi-lib` and `drasi-plugin-sdk` 22 times
each because successive package/feature selections changed the build graph.
`mysql_components` took about 1,021 s for 31 tests, and the MySQL
source lifecycle tests about 744 s.

**What remains, in order:**

The cleanup pass's Wave 0 did items 1, 2 and 4 for the MySQL container
suite (merging DrasiLib's 84 test programs follows):

- **Plugin rebuilds (`278ca6a6`).** A plugin crate is also a `cdylib`, so
  Cargo keeps one build of it per profile, and every selection that compiled
  plugins in `dev` replaced the previous build. Each selection now has its own
  profile (`test-plugins`, `test-host`, `test-host-otel`, `test-host-base`).
  A second consecutive build went from 183–227 s (117 crates) to 25–37 s
  (none); a warm `make test` from 595 s to 311 s. A cold build compiles 72%
  more crate builds, so CI cache misses cost more CPU and CI's cached
  `target` folder grows.
- **MySQL suite (`06426afe`).** Container start-up was 63% of its time.
  Tests that stay in their own database share one server per version and
  GTID mode: 1,126 s → 879 s (84 → 56 server starts). Tests that purge logs,
  pause the server, kill sessions, create users, crash or check teardown keep
  their own server. Not shared yet: the subscriber tests, which would need
  the database name passed through many helpers.
- **Debug info (`41bd4ff0`).** Workspace crates keep only line tables: the
  same rebuild time, 4% smaller test programs and 65% less incremental data.
  The coordinator workspace's `.cargo/config.toml` already sets `debug = 0`.

The rest stays here, including:

- **Five Cargo profiles** (low priority, speed). `make test` builds in
  `test`, `test-plugins`, `test-host`, `test-host-otel` and `test-host-base`
  (`Cargo.toml:229-240`, `Makefile:90-125`), so a change in a crate every
  profile uses, such as `drasi-contracts`, rebuilds the workspace five
  times. Find which selections can share a profile without the plugin
  rebuilds that the split removed (for example the three Host SDK feature
  sets in one profile with separate target directories), and measure a
  contracts change before and after.
- **macOS scanning of new binaries** (low priority, developer guidance).
  Gatekeeper (`syspolicyd`) and endpoint protection (Defender) scan every
  newly linked test binary and plugin library, a large part of a local
  rebuild. Note it in the testing guide with the usual remedies (adding the
  terminal under Developer Tools in Privacy & Security, and excluding the
  target directory where policy allows), measured on one machine.

- **MySQL suite, still about 15 minutes.** Run 2–3 of its tests at once
  (each test has its own server or database; the Podman machine's CPUs sit
  idle while one server starts). Share servers for the subscriber tests too.
- **MySQL 5.7.** Find out why it is supported: it reached end of life in
  October 2023, and its tests run an emulated Intel image on ARM machines
  (about 19 s per server start against 7 s for 8.4). Decide whether to end
  support or move its tests to an occasional job.

- one `tests/system` crate for the cross-plugin tests (`mysql_components`,
  `mssql_components`, `sqlite_components`, `network_loopback`, `paired_crash`,
  `storedproc_crash`, `otel_loopback`, `postgres_http_bootstrap`) and
  `lib-integration-tests`, which overlaps them;
- splitting `shared-tests` into `engine-tests` (the semantics suites) and
  `test-fixtures` (the container fixtures).

1. Stabilize build graphs: group compatible package/feature selections so one
   build serves several test runs, and keep incompatible host/plugin targets
   separate. Do not count cache deletion as an optimization.
2. Measure database start, readiness, assertions and cleanup separately for the
   MySQL plugin and lifecycle suites before choosing a fix.
3. Done: [CW-86](#cw-86)'s duplicate execution no longer runs.
4. Trial one shared database service with a fresh database per test for
   non-restart cases. The Garnet scenario tests already do this with a
   process-wide Redis container and per-test UUID scopes
   (`drasi-core/components/indexes/garnet/tests/scenario_tests.rs:37-64`). Keep
   dedicated containers for restart, binlog retention, corruption, credential
   and ownership tests. Verify shuffled/concurrent execution and cleanup before
   relaxing serialization ([CW-37](#cw-37)).

**Done when:** matched before/after measurements (cold and warm cache, same
feature groups) show shorter feedback without lost coverage, weaker isolation,
hidden cleanup failures or changed result oracles. Application performance is
[CW-40](#cw-40) and [CW-79](#cw-79), not this item.

### Semantic, application and API coverage

<a id="cw-89"></a>

#### Restore shared semantic and backend conformance wiring (CW-89)

**Kind:** Coverage wiring gap. **Area:** Core shared tests and indexes.
**Priority:** Medium-high. **Effort:** Medium.

Shared query scenarios in `drasi-core/shared-tests` are meant to run against all
three index backends: in-memory, RocksDB and Garnet. Nothing enforces this
(`drasi-core/shared-tests/AGENTS.md:5-6`), and many scenarios run only in
memory. A storage bug in, say, future-queue handling on RocksDB would not be
caught by those scenarios.

**What remains:** for each scenario below, wire it into the missing consumer site(s)
or record why the backend does not apply (for example, a middleware-only test
that never touches the index).

| Missing from | Scenarios |
|---|---|
| RocksDB and Garnet (index-dependent: temporal, future-queue, aggregation or operators) | `crosses_above_a_threshold` (both variants), `crosses_above_and_stays_above`, `crosses_above_three_times_in_an_hour`, `decrease_by_ten` (both), `rolling_average_decrease_by_ten`, `exceeds_one_standard_deviation`, `future_aggregations::{truefor_sum, truefor_grouped_sum, truelater_max}`, `windows::{sliding_window_max, sliding_window_avg_grouped}`, `sensor_heartbeat::not_reported_with_true_now_or_later`, `logical_conditions`, `string_operators::{contains_op, starts_with, ends_with}` |
| RocksDB only | `steps_happen_in_any_order` |
| Garnet only | `prev_distinct::prev_unique_with_match` |
| RocksDB and Garnet (likely backend-independent; confirm and record) | `document`, `unwind` (3), `remap` (3), `decoder`, `parse_json_test`, `promote_test`, `relabel`, `dapr_state_store::run_tests` |

Example: `shared-tests/src/in_memory.rs:707-709` runs
`future_aggregations::truefor_grouped_sum` against memory; neither
`components/indexes/rocksdb/tests/scenario_tests.rs` nor
`components/indexes/garnet/tests/scenario_tests.rs` calls it.

**Evidence:** the scenario lists above come from comparing the scenario calls in
`drasi-core/shared-tests/src/in_memory.rs` with the two backend
`scenario_tests.rs` files. Query-plugin delta assertions are tracked in
[CW-77](#cw-77), not here.

**Done when:** every index-dependent scenario runs on all three backends, or the
backend's exclusion is stated next to the wiring with its reason.

<a id="cw-77"></a>

#### Complete query behavior coverage through the loaded plugin (CW-77)

**Related review findings:** [CR-T01](#cr-t01) is a separate status-only
join-test gap in the Core engine tests; [CR-K11](#cr-k11) covers Garnet's
declared persistence.

**Kind:** Behavioral-parity qualification. **Area:** Core, Host SDK, test fixtures.
**Priority:** High before claiming complete behavioral parity with the
evaluator on `main`.
**Effort:** Medium to large, split by behavior.

Shared semantic cases run the same query scenarios through the query plugin
(statically linked and loaded), on
memory and RocksDB, on both Tokio flavors. Each step can assert both the
resulting rows (`rows`) and the emitted change set (`changes`). Only
`canonical_replacement` and `ordered_batch` set `changes`; the other six cases
(`disconnected` for Cypher and GQL, `optional_list`, `assignment_maps`,
`numeric_count`, `optional_join`) check rows only. A plugin that produced the
correct final rows but emitted a wrong or extra delta (for example, an
`update` where an `add` plus `delete` is expected) would pass those six.

**What remains:**

- Add expected `changes` to every step of the six row-only cases, including the
  optional/disconnected transitions and the aggregate transitions in
  `numeric_count`.
- Extend coverage to other supported behaviors not yet exercised through the
  loaded plugin, one behavior at a time, without inferring completeness from
  test names or counts.
- Run the semantic cases on Garnet. The query plugin refuses a Garnet provider
  that declares no durability
  (`query_rejects_unqualified_garnet_without_touching_storage`) and recovers
  over one that does
  (`declared_garnet_recovers_primary_output_and_separate_reset_markers`), but
  no semantic case uses Garnet.

**Evidence:** `Step { rows, changes }` and the change assertion in
`drasi-core/lib/tests/fixtures/query_semantics.rs:49-67,137-160`; cases at
`:216-435` (`changes` set only at `:385` and `:454`); plugin runner
`drasi-core/components/host-sdk/tests/query_plugin/semantics.rs:10-99`;
Garnet `drasi-core/lib-integration-tests/tests/garnet_recovery.rs:147-213`.

**Done when:** every shared semantic step asserts both rows and changes, each
supported behavior has an identified query-plugin case for its applicable
storage/runtime combinations, and unsupported profiles are explicit. Shared backend wiring is [CW-89](#cw-89); CI selection
is [CW-85](#cw-85).

<a id="cw-10"></a>

#### Finish public status and result consistency checks (CW-10)

**Kind:** Qualification. **Area:** Core, Server.
**Priority:** High. **Effort:** Medium to large.

Library callers, the Server REST API, logs and the UI should report the same
state for a component or query. Edge cases (partial startup or shutdown,
replacement, restart, failure) are where these views are most likely to
disagree, and they are not systematically tested.

**What remains:**

- Test public outcomes for: partial startup/shutdown, missing or duplicate
  components, and races between a reaction's starting state and live updates.
- Define what the compatibility graph view (`DrasiLib::get_graph`) shows versus
  full inspection. `ComponentKind` has only Instance, Source, Query,
  Reaction, BootstrapProvider and IdentityProvider, so a generic
  continuous model (for example a `drasi.standard/view` component) has no node kind.
  Either represent it or mark the snapshot as a partial projection so it is not
  presented as the complete graph. Unverified: whether continuous models are
  currently mapped to some other node kind or simply omitted.
- Cover these cross-entry conformance obligations:
  - [CW-22](#cw-22): the same classification, typed cause and operation context
    across library, REST, logs and UI.
  - [CW-23](#cw-23): snapshot/changed acknowledgement, coalesced readiness and
    failure, late callbacks, slow subscribers, reconnect and replacement;
    clients consume the snapshot rather than busy-loop, and coalesced status is
    not presented as a full event history.
  - [CW-34](#cw-34) and [CW-69](#cw-69): generated/property tests of streams,
    roles, references, cycles and unused bindings through equivalent entry
    points at the same validation phase; missing prerequisites remain a valid
    waiting state.
  - [CW-72](#cw-72): wrapped and unwrapped components advertise the same
    capabilities through failure, batching, progress, retirement, cancellation
    and scoped deletion; unsupported combinations reject rather than report
    successful cleanup.
  - [CW-26](#cw-26): exact metric counts, units and timing boundaries across
    normal work, retries, batching and failure. End-to-end completion is
    [CW-36](#cw-36).

**Evidence:** `drasi-core/lib/src/component_graph/node.rs:32-45,154-161`;
`drasi-core/lib/src/lib_core/ops/graph_ops.rs:56-58`.

**Done when:** for each scenario above, the library and Server report the same
truthful state and results through replacement, restart and failure, with a
test asserting each.

<a id="cw-13"></a>

#### Verify remaining query matching reports (CW-13)

**Related review finding:** [CR-T01](#cr-t01) identifies status-only join tests;
those checks cannot serve as result oracles for the reproductions below.

**Kind:** Investigation and fixes. **Area:** Core evaluator and parsers.
**Priority:** Conditional on reproduction. **Effort:** Medium to large.

Seven open issues report wrong results or runtime errors for queries that parse
and start successfully. Users get silently wrong rows or a query that stops
producing results.

**What remains:** reproduce each issue on the current branch, including changes
and removals, then fix it with a test or close it with evidence that it no
longer reproduces.

| Issue | Report | Open fix PR |
|---|---|---|
| [#795](https://github.com/drasi-project/drasi-core/issues/795) | `WHERE` on `OPTIONAL MATCH` drops the unmatched parent row | — |
| [#796](https://github.com/drasi-project/drasi-core/issues/796) | Outer variable in a node property map fails with `UnknownIdentifier` | — |
| [#797](https://github.com/drasi-project/drasi-core/issues/797) | Optional variable introduced after an aggregation fails with `UnknownIdentifier` | — |
| [#798](https://github.com/drasi-project/drasi-core/issues/798) | `IN` inside a list-comprehension filter gives the wrong result | — |
| [#807](https://github.com/drasi-project/drasi-core/issues/807) | Cyclic `MATCH` paths can count one relationship twice | [#912](https://github.com/drasi-project/drasi-core/pull/912) |
| [#808](https://github.com/drasi-project/drasi-core/issues/808) | `OPTIONAL MATCH` can lose or duplicate a row when partial paths cannot complete | [#915](https://github.com/drasi-project/drasi-core/pull/915) |
| [#812](https://github.com/drasi-project/drasi-core/issues/812) | Nested aggregation drops a grouping-key switch when the inner aggregate is unchanged | — |

Example (#795): with only `Team {id:'engineering'}` inserted,

```cypher
MATCH (team:Team)
OPTIONAL MATCH (person:Person)
WHERE person.teamId = team.id
WITH team, collect(person.id) AS personIds
RETURN team.id AS team, personIds
```

returns no rows; it should return `{team: 'engineering', personIds: []}`.

Quantified relationship patterns (variable-length paths) are rejected with a
typed unsupported-feature error and are not part of this item.

**Done when:** each issue has a merged fix with a regression test covering add,
update and delete, or is closed with evidence that it does not reproduce.

<a id="cw-12"></a>

#### Investigate reported errors in grouped results (CW-12)

**Related review findings:** [CR-C05](#cr-c05) and [CR-C06](#cr-c06) are
aggregation design questions, not demonstrated reproductions of the reported
bugs below.

**Kind:** Investigation and fixes. **Area:** Core evaluator and indexes.
**Priority:** Conditional on reproduction. **Effort:** Unknown until reproduced.

Four open issues report wrong or leaked state for grouped aggregations,
including one restart crash.

**What remains:**

| Issue | Report | Current state |
|---|---|---|
| [#384](https://github.com/drasi-project/drasi-core/issues/384) | A group whose aggregate returns to its identity value stays in the result set. Example: `MATCH (a) RETURN a.Name AS key, sum(a.Value1) AS my_sum`; insert `{Name:'foo', Value1:5}` then delete it; the result is `[{key:'foo', my_sum:0.0}]` instead of `[]`. | Open PR [#409](https://github.com/drasi-project/drasi-core/pull/409) ("Emit Removing when aggregating groups empty out") is not merged; `core/src/evaluation/parts.rs` still uses the `default_after` path. |
| [#498](https://github.com/drasi-project/drasi-core/issues/498) | `avg()` fails with `InvalidArgument(0)` after a restart with RocksDB persistence when a contributing value is `null`. | Still present: `Avg::snapshot` falls through to `InvalidArgument(0)` for `VariableValue::Null` (`drasi-core/core/src/evaluation/functions/aggregation/avg.rs:268-283`), while `apply`/`revert` handle it. |
| [#806](https://github.com/drasi-project/drasi-core/issues/806) | A second aggregation can drop a valid zero-count row. | Open fix PR [#907](https://github.com/drasi-project/drasi-core/pull/907). |
| [#411](https://github.com/drasi-project/drasi-core/issues/411) | `PartCurrent` result-owner entries are never cleared, so persistent backends accumulate one entry per distinct group key ever seen. | Applies once #409 lands; re-check then. |

**Done when:** each issue has a fix with exact result and restart/recovery
checks (including old group-record cleanup on RocksDB and Garnet), or is closed
with evidence that it does not reproduce.

### Recovery, lifecycle and failure qualification

<a id="cw-14"></a>

#### Extend input recovery qualification (CW-14)

**Kind:** Qualification. **Area:** Core, test-infra.
**Priority:** Medium for broader coverage; high before claiming crash recovery
for a deployment profile that is not listed below. **Effort:** Large.

When a process is killed, input that a source has already accepted but the query
has not yet committed must be reconstructed by the next process: nothing lost,
nothing invented, no duplicate committed output. This is proven for a few
source/storage combinations; most connectors and the loaded query plugin's
admission path are not yet covered by a real process-kill test.

**Currently proven (real SIGKILL, fresh process, RocksDB, both Tokio runtimes):**

| Test | Covers |
|---|---|
| `drasi-core/lib-integration-tests/tests/input_crash_recovery.rs:1228-1325` | 28 cases through the query plugin: lossless admission QoS (including a lost admission reply), standalone retained input and a shared journal; eager and paged storage; kill before and after query commit. Compares outputs, identities, payloads and progress with an uninterrupted oracle run. |
| `drasi-core/components/host-sdk/tests/network_loopback/durable_tests.rs:922-954` | HTTP and gRPC sources recover accepted input after process exit when the client never received its receipt. |
| `drasi-core/components/host-sdk/tests/query_plugin/durable/destinations/shared.rs:473-551`, `durable/bootstrap/coordinated/crashes.rs:56-158` | Loaded query plugin: shared-journal exit before/after commit; SQLite bootstrap exit while partial and after completion. |
| `drasi-core/components/host-sdk/tests/storedproc_crash.rs` (RCA-5, Podman, `make test-storedproc-crash`) | Loaded MySQL and PostgreSQL stored-procedure delivery reactions: a child process exits after the destination committed an operation but before the host recorded its progress, and after the last progress commit but before acknowledgement, for `exactlyOnce` (rows == inputs; empty cursor epoch) and `atLeastOnce` (inputs plus at most the one in-flight batch for a restarted in-memory producer under a new epoch; a persistent producer keeps its epoch and repeats nothing). SQL Server needs its explicit fixture and is not in this matrix. |
| `drasi-core/components/host-sdk/tests/paired_crash.rs` (RCA-4, RCA-6, Podman for PostgreSQL/MySQL, `make test-paired-crash`) | Loaded PostgreSQL (`drasi.postgres/transactions`, coordinated), MySQL (`drasi.mysql/transactions`, `startFrom: snapshot`) and SQLite (`replay-transactions`, coordinated) sources with their paired provider node connected to the source's bootstrap input, a durable reference query (RocksDB, `auto_reset`) and a capture reaction. A child exits (a) mid-snapshot with another provider page ready, (b) after every snapshot row before the completion commit, (c) right after the completion commit before any change-stream commit, and (d) after the query applied 2 of the 4 changes of one upstream transaction, before it commits it. Concurrent writes after the first snapshot page (PostgreSQL, MySQL) and a write while no process runs must arrive exactly once: replaying the delivered result envelopes over the completed initialization never adds a present row or touches an absent one and ends at the database's rows; (a)/(b) redo the initialization once (`reset_generation` 1), (c)/(d) do not; the transaction arrives as one 4-operation envelope and nothing else carries it; PostgreSQL slots never confirm past the WAL position preceding the uncommitted changes. With `strict` recovery a restart after (a)/(b) stops with `IncompleteBootstrap` for an operator reset instead (observed, not asserted). SQL Server needs its explicit fixture and is not in this matrix. |
| `drasi-core/components/host-sdk/src/plugins/tests/delivery_reaction/handoff.rs:401` (`delivery_reaction_storage_failure_is_retryable_and_resumes_without_loss`, RCA-7) | Loaded delivery reaction (external and transactional) in a graph whose delivery-progress storage fails from the first completion commit (applied or refused) until it recovers: the node shows a retryable `Processing` failure and does not acknowledge its input; after recovery the graph's in-place retry reopens the fenced ledger and resumes in the same generation without loss or a second effect. Operator Retry (replacement) while storage is still down is not qualified: replacement waits on the reaction's drain. |

**What remains:**

1. The 28-case matrix links the query plugin statically. Run the same
   admission/retained/shared boundaries, including the lost-admission-reply
   case, with the plugin loaded from its library (coordinate with
   [CW-77](#cw-77) and [CW-78](#cw-78)).
2. Add process-kill cases for the remaining durable connectors and initial-load
   paths: the shared and row modes of the database sources (the
   paired-handover matrix covers the single-owner transaction modes), SQL
   Server once its fixture runs in CI, and sources with durable admission
   journals.

**Example gap:** A producer admits 100 events through lossless QoS into a loaded
query plugin; the query has committed 60 when the process is SIGKILLed and the
admission reply for event 100 is lost. No test currently proves that a new
process emits exactly outputs 61-100 with the original identities and accepts the
producer's retry of event 100 as a duplicate rather than new work.

**Out of scope:** power-loss durability, memory-only queries, and exactly-once
external effects.

**Done when:** For each selected connector/storage profile, a fresh process after
SIGKILL restores outstanding input and stable retry identities without losing
accepted work, inventing progress or deleting unhandled messages. Duplicate
external effects are excluded only where the destination's declared
deduplication/transaction contract guarantees it; otherwise the test reports the
permitted at-least-once repeats.

<a id="cw-36"></a>

#### Make passing recovery checks prove completion (CW-36)

**Kind:** Qualification. **Area:** test-infra, Core.
**Priority:** High. **Effort:** Medium to large.

An end-to-end recovery test should pass only when every input was processed and
every output delivered exactly once, not merely when a final snapshot looks
right. test-infra has one such strict check (Building Comfort over the legacy
gRPC source and reaction with a SIGKILL), but it does not run against the
current Server, and every
other transport/deployment profile still relies on snapshot-only checks.

**Current state:**

- `test-infra/.github/workflows/e2e-building-comfort-completion.yml` (manual
  `workflow_dispatch` only) captures a completed 100,000-input reference, then
  requires exact SIGKILL recovery using
  `test-infra/e2e-test-framework/examples/recovery_comparison/qualify_building_comfort.py`
  and the `recovery-compare` tool (duplicates or reordering fail).
- A recorded macOS debug run (test-infra `13c24c5`) passed: all 99,981 room
  outputs and 49,860 aggregate outputs matched with no duplicates or reordering,
  and final state matched an independent replay. No Linux CI run of this
  workflow is recorded.
- `test-infra/.github/workflows/e2e-building-comfort-recovery.yml` (nightly) is
  still a snapshot/golden-equality gate, not a completion proof.

**What remains:**

1. Make the strict workflow work with the current Server ([Phase 2](#phase-2)).
   Server refuses queries unless the query plugin is loaded
   (`drasi-server/src/query_plugin.rs:11-19`), but the workflow builds only
   `drasi-source-grpc` and `drasi-reaction-grpc`
   (`e2e-building-comfort-completion.yml:60-72`) and the script copies only those
   two libraries (`qualify_building_comfort.py:313-321`). Build and ship
   `drasi-continuous-query` with `dynamic-plugin`, then record a
   passing Linux run.
2. Apply the same completion check to the other required profiles: HTTP
   standard/adaptive, gRPC adaptive, the HTTP/gRPC source plugins, and additional
   lost-reply windows.
3. Keep snapshot-only workflows labelled as such so they are not cited as
   completion evidence.

**Example gap:** Dispatching the completion workflow against current Server
`main` should fail at query creation because the query plugin is not loaded,
so the only strict recovery proof cannot currently be reproduced.
Unverified: not executed.

**Done when:** Each required profile has a completion workflow in which an
incomplete capture cannot pass, with an exact expected result and a recorded
passing run against current code.

<a id="cw-20"></a>

#### Verify interrupted reset across storage providers (CW-20)

**Kind:** Qualification. **Area:** Core and persistent providers.
**Priority:** High. **Effort:** Large, mainly failure testing.

Resetting or removing a query deletes its saved rows, progress and output in
several steps. If the process dies partway through, the next start must either
finish the reset or refuse to start; it must never reopen half-deleted state as
healthy. This is proven only partly, for RocksDB.

**Currently proven:**

- Loaded query plugin, process exit during rebuild and bootstrap
  (`drasi-core/components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain/rebuild_crash.rs`,
  `durable/bootstrap/coordinated/crashes.rs`).
- Loaded query plugin, non-atomic profile: process exits preserve publication and
  reset intent (`drasi-core/components/host-sdk/tests/query_plugin/durable/non_atomic.rs:388-399`).
- Loaded query plugin, corrupt rows/output with AutoReset
  (`query_plugin/durable/corrupt_recovery.rs:323-334`).
- RocksDB and Garnet checkpoint clear followed by in-process reopen
  (`drasi-core/components/indexes/rocksdb/tests/result_transactions/main.rs:1682`,
  `drasi-core/components/indexes/garnet/tests/resources.rs:299`); no
  process kill.

**What remains:**

1. Process-kill reset/deprovision cases for Garnet with declared durability
   (`drasi-core/lib-integration-tests/tests/garnet_recovery.rs`)
   and for the SQLite source's journal tables.
2. Kill points for the query plugin's atomic profile on RocksDB: after reset
   intent, before and after the wipe, and the same three points for
   deprovision, on both runtimes. The test that covered them for the retired
   linked query was removed with it.
3. Kill while a submitted storage delete is still in flight (cancelled caller),
   and repeated deprovision after a partial one.

A memory provider is not crash-durability evidence.

**Example gap:** A Garnet-backed query is reset; the process is killed after the
reset marker is written but before all index keys are deleted. No test shows that
the next start finishes the wipe or refuses, rather than serving the surviving
rows.

**Done when:** For each provider that advertises persistence, partly cleared
state cannot reopen as healthy, and explicit recovery restores correct rows,
progress and output identity.

<a id="cw-05"></a>

#### Extend safe-stop coverage to remaining shared resources (CW-05)

**Kind:** Qualification. **Area:** Core, shared resources and hosted instances.
**Priority:** High. **Effort:** Medium to large.

Stopping a component must not drop work it already accepted, and if a stop times
out the caller must be told who still owns the unfinished work. Single-component
graceful stop and a few shared paths are tested; several shared-resource
topologies are not.

**Existing coverage:** graceful drain and deadline refusal
(`drasi-core/lib/tests/lifecycle/graceful_stop.rs:225-252`), source admission
feedback shutdown (`drasi-core/lib/tests/pipes/source_admission_feedback_shutdown.rs`),
network source stop with in-flight commits
(`drasi-core/components/host-sdk/tests/network_loopback/durable_tests.rs:342`), and
bidirectional data draining before process exit
(`drasi-core/components/instance-host/tests/processes.rs:946`).

**What remains:** graceful and forced stop tests for:

- multi-stage required fan-out (one producer, several required subscribers, one
  of them slow);
- a disconnected subscriber that still has unacknowledged required work;
- components sharing one transaction domain or a component-private shared
  resource;
- a stop whose caller is cancelled or times out, verifying the resource stays
  owned and reported until the real stop finishes;
- the remaining storage providers (Garnet, redb).

**Example gap:** Source → continuous model → two required reactions; reaction B is slow. A
graceful stop with a 1 s deadline times out. No test checks that the undelivered
items for reaction B stay owned and visible in status rather than being dropped when
the stop caller gives up.

**Done when:** No supported stop path abandons accepted work, hides incomplete
cleanup or interrupts a shared owner that was not reported.

<a id="cw-07"></a>

#### Verify overlapping application changes (CW-07)

**Kind:** Qualification. **Area:** Core management.
**Priority:** High. **Effort:** Large, mainly testing.

Saved configuration changes and start/stop/replace/remove requests can arrive at
the same time. The result must keep each accepted change owned, keep conflicting
changes ordered, and report exactly which changes applied and which failed.
Individual conflicts are tested; adversarial interleavings are not.

**Existing coverage:** concurrent revision writers
(`drasi-core/lib-integration-tests/tests/management.rs:1213`),
concurrent add/rename (`drasi-core/lib/tests/graph/component_identity.rs:385`),
conflicting batch bindings (`drasi-core/lib/tests/management/configuration_batch_identity.rs:644`),
and stale-owner shutdown (`drasi-core/lib-integration-tests/tests/managed_resources.rs:1082`).

**What remains:** schedule-controlled tests that interleave:

- a saved configuration change with start, stop, replacement and removal of
  the same and of unrelated components;
- failed construction and cancelled callers while unrelated operations continue;
- [CW-71](#cw-71) retention against a concurrent snapshot change, replay of an
  expired request (`RequestExpired`, `drasi-core/lib/src/management/store.rs:136-138`),
  namespace isolation, and key rotation or an unavailable key.

Keep the existing contracts (stale-preview rejection, isolated start groups);
do not replace them with all-or-nothing deployment rollback. Persistent restart
schedules belong to [CW-39](#cw-39).

**Example gap:** Client A saves a configuration that replaces query Q while
client B issues `stop Q` and client C removes Q's source. No test pins down the
final topology and the per-request results for every ordering of these three.

**Done when:** Accepted changes remain owned, conflicting changes stay ordered,
and reported results distinguish applied changes from failures for each tested
interleaving.

<a id="cw-08"></a>

#### Complete cleanup checks across providers (CW-08)

**Kind:** Qualification. **Area:** Core, providers, SDK/Host.
**Priority:** High. **Effort:** Large, mainly testing.

When a component is stopped or removed, its tasks, threads, connections and
storage handles must be released, or, if cleanup fails or is cancelled, kept
and reported so a later retry can finish. The loaded query plugin has this
coverage; other components and storage providers do not.

**Existing coverage (query plugin):**
`drasi-core/components/host-sdk/tests/query_plugin/durable/retained_recovery.rs`
(retained reads wait for Host cleanup after plugin stop; failed queries do not
expose uncertain state).

**What remains:**

1. Combined cleanup tests for the other components (sources, reactions,
   view/scheduling continuous models) on each storage provider they support.
2. Failed and cancelled cleanup that is retried: the resources and the original
   error must survive until a retry succeeds.
3. Count tasks, threads, connections, already-submitted blocking storage work and
   rejected construction results ([CW-17](#cw-17)). Report retained
   failed-cleanup owners separately from actual leaks. Rust task/FD checks do not
   cover foreign allocations or whole-process RSS.

**Example gap:** An HTTP source's `stop` fails because its listener close
times out. No test checks that the port stays owned and reported, and that a
second `stop` releases it.

**Done when:** Each selected combination releases its actual resources or
reports unfinished ownership truthfully, including after repeated cleanup
attempts.

<a id="cw-39"></a>

#### Test the remaining combinations of failures (CW-39)

**Kind:** Qualification. **Area:** Core, providers, connectors and test-infra.
**Priority:** High. **Effort:** Large.

Most recovery tests inject one failure at a time. Real incidents combine them
(for example a crash while a destination reply is lost and a storage write
fails). This item adds tests for selected combinations, compared against an
independent oracle.

**What remains:** combination tests, each checking rows, progress, scheduled work
and external effects against an oracle:

- lost retained history together with a storage failure;
- wall-clock change together with restart;
- held late input across a crash;
- a disconnected subscriber with damaged history;
- a lost destination reply together with a failed completion write;
- live changes arriving during bootstrap; multi-source snapshots where one source
  fails or is slow; an unavailable source position;
- repeated timer bursts; reconstruction after each transaction-participant
  boundary.

Apply the same matrix to newer capabilities instead of duplicating it under their
own entries: view-transform snapshots and lifecycle, [CW-71](#cw-71) persistent
housekeeping and key recovery, slow monitoring destinations (Server OTLP export), and
[CW-29](#cw-29)/[CW-74](#cw-74) capacity and rate/window bounds (with controlled
clocks through cancellation, slow subscribers, failed replies and restart). The
mixed query/non-query scheduling chain is [CW-82](#cw-82).

A failed configuration read must fail start without wiping state. The test that
showed this for the retired linked query path was removed with it; add one for
the query plugin.

**Example gap:** A reaction's destination applies a batch but the reply is lost;
while the reaction retries, the checkpoint write fails and the process is killed. No
test asserts the exact delivered set and checkpoint after restart.

**Done when:** Each selected combination has exact expected data, progress,
effects and cleanup outcomes rather than an inference from single-failure tests.

<a id="cw-03"></a>

#### Check remaining extension failure boundaries (CW-03)

**Kind:** Investigation/hardening. **Area:** Core, providers and plugin boundaries.
**Priority:** High. **Effort:** Medium to large.

A panic inside a factory, provider, validation or destructor callback must not
take down unrelated components or leave a damaged object in use. Core runs
component callbacks through panic-catching wrappers
(`drasi-core/lib/src/graph/engine/execution.rs`) and the plugin
SDK/Host wrap FFI callbacks, but no audit has confirmed that every callback path
is covered.

**What remains:** List factory `create`, provider (index, secret store,
identity, component state, admission journal), data-validation and drop/destroy callbacks reachable from Core and Host, and
mark which run inside a catch. For each uncovered path, write a test that panics
there; add protection only where the test shows a real unprotected failure.

**Example check:** an index provider whose `create_indexes` panics during query
construction should produce a failed component with a diagnostic, while other
components in the graph keep running.

**Done when:** Each audited callback has a test or a documented reason it is
safe; failures produce useful diagnostics, damaged objects are not reused, and
unrelated healthy work continues.

**Resolved (RCA-8): panics in owned workers.** A panic inside a worker
registered with `workers::spawn_owned_worker` (or its `try_`/blocking variants)
from an operation is reported to the SDK instance when it happens; the
Host waits on the independent `WORKER_FAILURE` operation through
`Component::worker_failures` while the node processes, so the node
fails within a bounded time as a retryable `Processing` failure, withdraws its
readiness, and Retry starts it cleanly
(`drasi-core/components/host-sdk/tests/worker_failure.rs`, loaded on both
Tokio flavours; `drasi-core/lib/tests/lifecycle/worker_failures.rs`). Workers
started with plain `tokio::spawn` remain unobserved until joined.

<a id="cw-21"></a>

#### Investigate remaining retry and completion questions (CW-21)

**Kind:** Investigation. **Area:** Core merge, admission and delivery recovery.
**Priority:** Conditional on reproduction. **Effort:** Unknown until reproduced.

These are open questions about whether retries and completion confirmations are
classified correctly. Each needs a reproduction or an evidence-backed closure.

**Questions:**

1. **Retries without an original timestamp.** Unverified which component this
   applies to; confirm whether a retried admission/replay that lacks the
   original source timestamp can be reordered or treated as late by the
   time-based merge.
2. **Clock changes during time-based merging.** The merge's grace deadlines use
   the monotonic `tokio::time::Instant` and restart from activation
   (`drasi-core/lib/src/graph/continuous_models/time_merge.rs`), so wall-clock
   jumps should not affect them. Confirm with a test or close with that rationale.
4. **Uncertainty for writes never attempted.** Check whether a storage commit that
   was rejected before submission (for example cancelled while waiting for the
   mailbox) is reported as "uncertain" rather than "rejected"
   (`drasi-core/lib/src/graph/pipe/qos/ingress.rs:941`,
   `admission.rs:415`).

Expired replay/request identities already reject explicitly in QoS admission,
delivery, time merge and the management store, so they are not listed here.

**Done when:** Each question has a clear result distinguishing rejected, saved
and genuinely uncertain work, with a fix where a failure is reproduced.

<a id="cw-35"></a>

#### Resolve the remaining ownership and limit findings (CW-35)

**Kind:** Investigation (two items confirmed by code reading). **Area:** Core
lifecycle and storage. **Priority:** Conditional; low practical impact for item 1.
**Effort:** Small for items 1-2; unknown for the rest.

These are specific review questions about lifecycle state, removal policy and
ownership at failure boundaries. Two are visible in the code; the others need a
reproduction before any change.

**Confirmed by code reading:**

1. **`open_run` sets `Starting` before validating the epoch.**
   `drasi-core/lib/src/graph/engine.rs:437-442` replaces the state
   with `GraphState::Starting` and then increments the `u64` `run_epoch` with
   `checked_add`. On overflow it returns an error but leaves the graph in
   `Starting`, and later `open_run` calls reject that state. Overflow of a `u64`
   counter is practically unreachable; fix by validating before mutating and add
   a unit test.
2. **`Unbind` ignores `RemovalPolicy::Reject`.** The reference documentation says
   Reject refuses "a change that breaks required dependencies"
   (the maintainers guide's "Changing a running graph" reference;
   `drasi-core/lib/docs/developer-guide/README.md:5732`), and component removal
   honours it (`drasi-core/lib/src/graph/engine/controller/reconcile/preview.rs:371`).
   `DesiredMutation::Unbind` with `Reject` removes the relationship
   unconditionally (`preview.rs:590-621`), even if it is
   `required_for_binding`. Decide what Reject means for Unbind (for example,
   refuse when the subscriber still requires the edge or has waiting work), then
   align code, docs and tests.

**Needs reproduction:**

3. Can a transient control failure leave a component blocked after its
   prerequisite recovers, with no retry or reconciliation path?
4. Can a rejected addition or resource release a claim too early or keep an
   unreported owner? (The competing reaction deprovision paths of the legacy
   reaction manager are removed.)
5. Does a timeout or cancellation during a query source-transaction storage
   operation keep the submitted operation owned, and its outcome reported as
   uncertain, until it actually completes?

Missing prerequisites and retained/fenced cleanup ownership are expected
behaviour, not failures.

**Done when:** Each item has a fix with a test or an evidence-backed closure.

<a id="cw-82"></a>

#### Prove a mixed query and non-query scheduled pipeline (CW-82)

**Kind:** Optional cross-component qualification. **Area:** Core, fixtures.
**Priority:** Required before advertising a combined query + non-query scheduling
profile. **Effort:** Medium.

Scheduled (timer-driven) work is qualified separately for queries and for a
standalone continuous model that is not a query
(`drasi-core/components/host-sdk/tests/scheduling/`, which states it is
not this profile). No test runs both in one persistent application, so it is
unproven that their checkpoints, pending work and outputs recover consistently
together.

**What remains:** one test application built from existing parts, with no new
connector, evaluator or graph owner:

- SQLite source with bootstrap
  (`drasi-core/components/host-sdk/tests/sqlite_components/`);
- the stateful non-query scheduling continuous model
  (`drasi-core/components/host-sdk/tests/fixtures/scheduling_fixture.rs`);
- the loaded query plugin;
- a handled capture reaction;
- real persistent (RocksDB) storage.

Scenarios: bootstrap while live input continues (exact rows, gap-free handover);
cancel initialization (ownership retained, cleanup awaited); schedule, replace and
cancel work alongside state changes (rollback leaks neither state nor timers);
advance the clock with no new input and check both components' due output and
provenance.

**Example:** The SQLite source bootstraps 1,000 rows; the scheduling continuous model
delays each by 5 s; the query aggregates the delayed rows. The process is killed
after the continuous model commits a scheduling request but before the query commits
the resulting output. After restart, the due item must be emitted once and the
aggregate must match an uninterrupted run.

**Done when:** Both Tokio runtimes pass real subprocess exits around bootstrap
completion, scheduling-request commit and due-work/output commit. Fresh processes
recover exact checkpoints, pending work, rows and output identities without
duplicate committed completion or abandoned cleanup. Other multi-failure
scenarios remain in [CW-39](#cw-39).

<a id="cw-111"></a>

#### Qualify chained bootstrap and subscription topologies (CW-111)

**Kind:** Qualification. **Area:** Core, Host SDK. **Priority:** High before
claiming support for multi-stage query pipelines. **Effort:** Medium.

Each subscriber opens its own bootstrap session with its upstream, receives a
snapshot and a cut-off watermark, and then drops live input at or below that
watermark. Bootstrap evaluation is not emitted on the output pipe. This handover
is tested for chains that start at a source (relay fan-out, fan-in of two
relays, a late subscriber off a relay, restart via a relay) but query-to-query
bootstrap is tested for only two hops: once in-process
(`source_relay_and_upstream_query_snapshot_merge`) and once with two volatile
loaded queries (`query_plugin/upstream_snapshot.rs`).

**What remains** (build a topology matrix, linked components first, then loaded
plugins; harnesses: `lib/tests/recovery/graph_bootstrap.rs` helpers,
including a late subscription via `control.add_component` + `control.connect`, and
`query_plugin/upstream_snapshot.rs`, `query_plugin/durable/bootstrap/` and
`query_plugin/bootstrap/`):

1. Three or more queries in a row over bootstrap edges.
2. A subscriber added to a running chain off an upstream query or continuous model,
   not only off a source relay.
3. Restart and process kill partway down a durable chain over edges (see
   [CW-109](#cw-109)).
4. One upstream query bootstrapping several downstream queries (fan-out over
   query edges).
5. One query bootstrapping from two upstream queries (fan-in over query edges).
6. An end-to-end chain into a reaction, checking how initial state reaches it (see
   [CW-110](#cw-110)).
7. The refusals: `query → middleware`, and persistent-from-volatile once it is
   a binding refusal ([CW-106](#cw-106)).

**Known limits that bound this work:** [CW-92](#cw-92) (no graph-wide
rebootstrap), [CW-106](#cw-106) and [MY-36](#my-36) (progress persistence not
compared along edges), [CW-94](#cw-94) (no live rebinding), [CW-82](#cw-82) and [CW-05](#cw-05).

**Evidence:** `drasi-core/lib/tests/recovery/graph_bootstrap.rs:880`
(two-hop merge), `:1005` (late subscriber via relay only);
`drasi-core/components/host-sdk/tests/query_plugin/upstream_snapshot.rs`;
`drasi-core/lib/src/graph/bootstrap.rs:112` (`served_source`),
`bootstrap/serve.rs:227` (`serve_output_snapshot`),
`bootstrap/snapshot_server.rs:25` (`BootstrapSnapshotServer`).

**Done when:** every topology above passes with independent result oracles
(no loss, no duplicate across the snapshot/live boundary) on both Tokio
flavours, through linked components and loaded plugins, or is refused at
binding with a documented reason.

<a id="cw-151"></a>

#### Test Rebootstrap and a source Reset end to end through real plugins (CW-151)

**Kind:** Test (qualification). **Area:** Core (`lib` managed updates),
Host SDK, query plugin, database sources. **Priority:** Medium.
**Effort:** Medium.

Update plans of `Rebootstrap` and `Reset` are checked by a unit table
(`lib/src/graph/engine/update_plan/tests.rs`) and run end to end only with
the deterministic test components: the Host SDK `migration` suite
(`components/host-sdk/tests/migration/cases.rs`, `total_rebuilt`,
`total_recreated_with_its_state`, `total_reset`, on memory and durable
stores) and `lib/tests/management/reset.rs` (a fixture continuous model).
No test runs them through a real plugin, so the plugins' own plans,
bootstrap providers and stores are not covered.

Two cases are missing:

1. **Rebootstrap through the query plugin** with a bootstrap input from a
   real source (SQLite, and PostgreSQL in the container suite): change the
   query's text, check the plan, and check the rebuilt results and those of a
   stateful subscriber against an independent oracle, on a running and on a
   stopped instance, and across a process exit during the rebuild.
2. **A Reset of a source that has stateful subscribers and an admission
   journal.** A source Reset is refused when its recovery configuration
   would change ("recovery configuration cannot change without verified
   drain or explicit retirement", `lib/src/management/transitions.rs:12`).
   What a Reset keeps for an admission journal was decided with
   [CW-143](#cw-143) (the journal and the state committed with it are kept),
   but no test applies a Reset to such a source and checks its subscribers.

**Done when:** both cases pass on both Tokio flavours with loaded plugins,
with result oracles showing no lost or duplicated change.

### Plugin boundaries, platforms and execution qualification

<a id="cw-41"></a>

#### Complete checks using real plugin libraries (CW-41)

**Kind:** Safety audit/qualification. **Area:** ABI, SDK/Host, instance-host and contracts.
**Priority:** High. **Effort:** Large.

Most boundary tests construct plugins from statically linked definitions, so they do
not prove that a separately built `cdylib` loaded through the C ABI rejects bad
input, honours cancellation and releases its resources. The unsafe FFI code in
the ABI, SDK, Host and instance-host has also not had a complete safety review,
and there is no fuzzing of the binary decoders.

**What remains:**

1. **Loaded-library contract matrix.** Using independently built dynamic
   libraries, test malformed data, ABI/version rejection, cancellation, delayed
   callbacks arriving after a replacement instance has started, and repeated
   create/dispose cycles. Measure per-instance resource release and distinguish
   it from libraries deliberately kept loaded for the process lifetime.
2. **Conformance kit through loaded libraries.** Running every plugin's kit
   through its freshly built dynamic library is owned by the
   [standard plugin test harness](#dx-11).
3. **Ingress rejection has no graph effect.** HTTP and gRPC source tests check
   401 + `WWW-Authenticate`, 429 and gRPC `UNAUTHENTICATED`/`RESOURCE_EXHAUSTED`
   plus TLS/mTLS listeners in-process
   (`drasi-core/components/sources/http/src/tests.rs`,
   `.../sources/grpc/src/tests.rs`). Add loaded-library tests asserting that a
   rejected single-event, batch or producer-session request produces no graph change.
4. **Connector parity ([CW-44](#cw-44)).** Compare the legacy crates' behaviour
   against the real source, bootstrap and reaction plugins, static and dynamic,
   on both Tokio flavours and with actual Server consumers: failure,
   cancellation and cleanup, bounded CDC paging, streamed snapshots,
   credentials, schema catalogs and procedure effects. Restart ownership is
   shared with [CW-14](#cw-14).
5. **Format fixtures ([CW-18](#cw-18), [CW-19](#cw-19), [CW-76](#cw-76)).**
   Keep fixed byte fixtures for envelopes, graph definitions, QoS/delivery
   metadata and query state; check version/header dispatch happens before payload
   decoding and that refusal does not reset valid state. Cover oversize/over-deep
   input and drop on error/cancellation paths, and boundary-size or malformed
   fragments across snapshot, replay, recovery and follow without partial results,
   lost acknowledgements, unbounded allocation or leaked provider retention.
6. **Unsafe-code review** requested in the
   [PR #988 native FFI safety review](https://github.com/drasi-project/drasi-core/pull/988#pullrequestreview-5591475780):
   inventory unsafe operations in the ABI, SDK, Host and instance-host; check
   each pointer's lifetime, callback/release order and cross-thread
   `Send`/`Sync` use against the opaque-handle contracts; add a failing test for
   every uncovered contract. A `SAFETY` comment is not proof of review, and an
   unsafe count or a missing defensive null check is not a finding without a
   reproduction through a supported call.
7. **Fuzzing and model checking.** No fuzz, proptest/quickcheck, loom or Miri
   setup exists in the workspace (custom seeded/model tests do). Fuzz
   envelope, binary, graph-change, query and wire decoding including error-path
   drop and bounded allocation; use Miri for applicable unsafe helpers and loom
   (or equivalent) for acknowledgement/journal/pipe interleavings. Add tooling
   only where it covers a named missing boundary.

Query-specific behaviour coverage belongs to [CW-77](#cw-77).

**Example:** load a source `cdylib`, start instance A, replace it with B, then
let A's delayed callback fire. Today no test proves the Host drops A's callback
rather than applying it to B's graph.

**Done when:** The selected loaded libraries reject invalid calls, release
per-instance resources, and never let an old instance's callbacks act on its
replacement; the unsafe inventory is complete with tests for each contract; and
the decoders have fuzz targets. Fixture runs (normal, repeated, failed-start)
remove only the containers and volumes they own. An environment failure or a
skipped database case does not count as a passing run.

<a id="cw-67"></a>

#### Qualify the pinned Protocol Buffers compiler in CI and release builds (CW-67)

**Kind:** CI qualification. **Area:** Core plugin/coverage workflows and the
plugin release builds.
**Priority:** Medium. **Effort:** Small to medium.

CI and the plugin release builds install a pinned, checksum-verified `protoc`,
but the setup has only been exercised locally (macOS and Linux ARM64). It has
not run on GitHub-hosted runners, never on Windows, and the release build
containers have not been built with it, so it is unknown whether the FFI,
coverage and release workflows actually build with it.

**Current setup:** `drasi-core/.github/actions/setup-protoc/action.yml` first runs
`ci/test_install_protoc.py` (corrupt archive, wrong version, unsupported platform,
existing directory) and then `ci/install_protoc.py`, which installs protoc 36.2
(`ci/install_protoc.py:19`) with per-platform SHA-256 pins and exports
`PROTOC`, `PROTOC_INCLUDE` and `PATH`. It is used by `test-ffi.yml`
(Linux x86_64, macOS arm64, Windows x86_64 matrix at `:28-41`),
`coverage.yaml` (both jobs) and `test-integration.yml`.

The release builds of `publish-plugins.yml` install the same compiler with
`ci/scripts/install-protoc.sh` (Linux x86_64 and aarch64; `main`'s #1007,
ported in `e86e39985` with this branch's version and checksums) instead of the
distribution's `protoc`, which is too old for the proto3 `optional` fields in
`components/sources/grpc/proto/admission.proto`. The five `Dockerfile.cross-*`
images run it and set `PROTOC`, `PROTOC_INCLUDE` and `PATH`;
`ci/scripts/build-plugins-manylinux.sh` runs it in the manylinux containers.
`ci/test_install_protoc.py` runs the script against stand-in commands and
checks that its version and checksums are those of `ci/install_protoc.py`.

**What remains:** Run those workflows on their real runners and fix any failures.
`test-ffi.yml` runs on pull requests to `main`, `feature/*` and `release/*` or on
`workflow_dispatch`; this branch has no recorded workflow runs. Build the five
cross images and run the manylinux build (`publish-plugins.yml`, or `cross
build` and the manylinux script locally with Docker), and check that the gRPC
source builds in each. Remaining CI
supply-chain points from the
[PR #988 review](https://github.com/drasi-project/drasi-core/pull/988#pullrequestreview-5591475780)
should be checked against the result.

**Example:** `gh workflow run test-ffi.yml --ref <branch>` should show
`libprotoc 36.2` in the setup step on all three runners and a green FFI build.

**Done when:** CI logs record the expected compiler version on Linux, macOS and
Windows, the installer's negative tests pass in CI, the cross-platform
native build/wire checks pass, and every release target's plugin build reports
`libprotoc 36.2` and builds the gRPC source.

<a id="cw-91"></a>

#### Qualify isolated hosts and prepared-peer deployment profiles (CW-91)

**Kind:** Platform/network qualification. **Area:** instance-host, bridge, Server and CI.
**Priority:** Required before advertising an additional profile. **Effort:** Large.
**Depends on:** The selected platform/containment capabilities in [CW-75](#cw-75).

Running graph instances in child processes or on prepared remote peers is only
tested on Unix and on local/VM networks. Any other platform or network profile
must not be advertised until it is tested; Windows cannot be inferred from
compilation or from a Unix run.

**Current state:** The process host is Unix-only
(`drasi-core/components/instance-host/src/lib.rs:8-17` are `#[cfg(unix)]`).
Process tests are in `components/instance-host/tests/processes.rs`; the cross-host
network test requires a prepared Podman peer named by `DRASI_NETWORK_CONTAINER`
(`components/instance-host/tests/network/mod.rs:397`, setup in
`components/instance-host/README.md:376-385`).

**What remains:** For each platform/provider to be advertised, prove:

- parent/child/grandchild ownership and cleanup on parent death;
- child graph failure while its PID survives;
- version and authentication rejection, lost admission receipts and stale connections;
- namespaced persistent reopen and interrupted reset;
- resource use measured across the whole process tree;
- prepared-peer links across real network partitions and prolonged disconnects,
  with a partition reported as unknown remote state — not as a stopped peer and
  not as permission to launch an unfenced duplicate.

Keep kernel-containment, in-process unwind and native-abort boundaries explicit.
This adds no remote method executor, distributed transactions or automatic remote
provisioning. Compiler/build-wire checks are [CW-67](#cw-67); the loaded-library
contract matrix is [CW-41](#cw-41).

**Example:** kill the parent Server while a child instance host is mid-commit
over a partitioned link; the peer must report unknown state and the restarted
parent must not start a second writer for the same namespace.

**Done when:** Current-source evidence supports each advertised hosting and
network profile; unavailable environments are listed under [CW-78](#cw-78)
rather than counted as passes.

<a id="cw-78"></a>

#### Run the complete existing suites on the current query integration (CW-78)

**Kind:** Execution/CI qualification gap. **Area:** Core, Server, CI.
**Priority:** High before declaring the current code fully tested.
**Effort:** Medium plus any reproduced failures.

The existing Core and Server suites have been run locally, but several required
cases need environments that were not available, so the code cannot yet be
called fully tested on all supported platforms. These cases are skipped or
gated today and must not be counted as passes.

**What remains:** Run the following in their required environments, fix any
failures, and record results against the current revision:

| Gated cases | Location | Requirement |
|---|---|---|
| Real SQL Server source/reaction (static and dynamic, both runtimes) | `drasi-core/components/host-sdk/tests/mssql_components/main.rs:670-690` (ignored); `drasi-server/tests/native_mssql_test.rs` (needs `DRASI_MSSQL_*` settings) | User-approved isolated SQL Server environment |
| Cross-OS instance-host network case | `drasi-core/components/instance-host/tests/network/mod.rs:397` | `DRASI_NETWORK_CONTAINER` Podman peer (a prepared Linux peer) |

Families without a plugin ([CW-44](#cw-44)) bring their own gated suites
(Oracle, live market data, OS keychain and cloud credentials) when they are
ported. The full suites should also be re-run on Linux x86_64
and Windows, not only on the local macOS/ARM machine.

**Example:** on a machine without an approved SQL Server environment,
`make test-mssql-plugins` cannot run the live SQL Server cases, so a passing
workspace run says nothing about them.

**Done when:** All existing required suites pass with traceable current-revision
results; anything still unavailable is named as a blocker, not an exemption.
Preserve parent-driven subprocess fixtures and real backend cleanup. Test
selection policy is [CW-85](#cw-85). New
query-plugin assertions belong to [CW-77](#cw-77), Server failure scenarios to
[SW-21](../../../drasi-server/docs/remaining-work.md#sw-21), and live example
acceptance to [SW-23](../../../drasi-server/docs/remaining-work.md#sw-23).

### Application and query plugin performance qualification

<a id="cw-40"></a>

#### Measure larger and longer-running applications (CW-40)

**Kind:** Performance qualification. **Area:** Core, Server, test-infra.
**Priority:** High for release claims. **Effort:** Large.

There is no reproducible performance comparison between this branch and `main`,
and no agreed limits for latency, CPU, memory or disk at realistic application
sizes. Without them, no release can make performance or scalability claims.

**What remains:**

1. Agree acceptable limits (response time, processing cost, memory, disk) per
   selected deployment profile before measuring.
2. Build a reproducible comparison against `main`, pinning both revisions,
   toolchain, features, input and expected-result oracle, providers and storage
   guarantees. Check output equivalence before comparing throughput.
3. Measure throughput, end-to-end and control tail latency, CPU, allocations,
   memory/disk growth and cancellation responsiveness, covering: one vs many
   queries, small vs large payloads, fast vs slow fan-out, recovery disabled vs
   enabled, both Tokio runtime flavours, shared storage, outages and prolonged
   operation.

**Existing tools to reuse:** `drasi-core/lib/benches/measure-core-workloads.py`
(release workloads) and `drasi-core/lib/benches/core_resource_soak.rs` (resource
soak; measures live Rust allocations, tasks and descriptors, not foreign
allocations or RSS). The CPU-scaling reference in the
[maintainers guide](computation-graph-maintainers-guide.md#measure-the-path-actually-changed)
is a separate bounded acceptance workload, not a general speedup claim. The
legacy `drasi-core/query-perf/run_perf_tests` launcher (four scenarios ×
memory/RocksDB/Redis) is not a correctness gate; its defects are in
[SW-22](../../../drasi-server/docs/remaining-work.md#sw-22) — keep its scenarios
and backend distinctions if it is replaced. Test-runner build cost is
[CW-87](#cw-87); query plugin overhead against the in-process evaluator of
`main` is [CW-79](#cw-79).

**Example:** 50 continuous queries over one source at 5,000 changes/s for 24
hours on RocksDB with recovery enabled, run on both this branch and `main`,
reporting p99 end-to-end latency, RSS and disk growth against agreed limits.

**Done when:** Each selected deployment profile has repeatable measurements,
exact result checks and documented operating limits.

<a id="cw-79"></a>

#### Measure query plugin overhead against the in-process evaluator (CW-79)

**Kind:** Performance qualification and measured fixes. **Area:** Core, Host SDK.
**Priority:** High before claiming performance parity. **Effort:** Medium.

Queries run only in the query plugin. The plugin adds ABI, codec and
service-boundary costs that have not been measured against the in-process
evaluator of `main`. Until they are, performance parity cannot be claimed.

**What remains:**

1. Run matched workloads (graph-driven projection, joins and aggregates,
   scheduled output, large reads, slow-subscriber backpressure) on this branch and
   on `main` with identical inputs, providers, persistence guarantees and
   expected results, pinning revisions, toolchain and features. A different
   recovery or storage profile is not a fair baseline.
2. Measure throughput, end-to-end and control tail latency, CPU, allocations,
   memory, evaluator setup count and codec/service-boundary cost on both
   runtimes. Separate the cost of the plugin interface (statically linked) from
   the cost of dynamic loading.
3. Agree workload-specific bounds, then fix material regressions in Core or
   shared helpers, not by adding another evaluator, a cached row mirror or
   weaker recovery.

Starting points: `drasi-core/components/host-sdk/examples/plugin_fast_path.rs`
(recovery-disabled arithmetic through the cdylib ABI) and
`drasi-core/lib/benches/fast_path.rs`.

**Example:** a two-hop join with `count()` aggregation over 1M changes, run
through the loaded query plugin and on `main` with the same RocksDB recovery
settings, comparing p99 latency and allocations per change.

**Done when:** Reproducible matched runs meet the agreed bounds with exact
results. Overhead outside the bounds stays recorded as reproduced work; a report
alone is not parity. Larger deployments and long-duration comparisons against
`main` are [CW-40](#cw-40).

<a id="testing-audit-evidence"></a>

### Known testing limitations

These limits apply to the current test suites and should be kept in mind when
citing test results:

- No mutation testing, coverage-gap study or flakiness study has been done;
  passing tests are not proof of assertion quality.
- No fuzz, property-testing or Criterion harnesses exist; custom seeded/model
  tests and release workloads exist instead (see [CW-41](#cw-41), [CW-40](#cw-40)).
- JavaScript, tutorial, Move-a-wall, cloud-provider and test-infra E2E
  behaviour has not been re-run against the current revision. The GPU Cluster
  Lab's launcher checks (`examples/lib/gpu-cluster-lab/embedded/demo check`,
  every mode) passed on 13 December with the lab's own host and with the stock
  Drasi Server.
- Environment-gated cases (SQL Server, cross-OS network) are listed in
  [CW-78](#cw-78).
- `cargo test --workspace -- --include-ignored` also compiles doc examples
  marked ```` ```ignore ````, which are not meant to build, so doctests fail in
  that mode only. Run ignored tests with `--lib --tests` or per target.
- drasi-lib's own unit tests use a `#[cfg(test)]` query fixture
  (`graph::query::fixture::test_query_factory()`, implementation `drasi.test/query`),
  not the query plugin; lib/tests, lib-integration-tests and host-sdk tests use
  the plugin. Check construction before citing a test as query-plugin evidence.
- Standalone GDELT/Wikidata generated-file tests in `test-infra` and the
  standalone GPU Lab workspace are outside their parent Cargo workspaces and run
  only when explicitly selected.

<a id="code-review-findings"></a>

## Items derived from a review of existing code

This section incorporates the **59 retained findings** from the review of
implementation comments and adjacent unfinished paths. It covers the query
engine, shared value types, Lib, plugins and their supporting crates. Findings
about legacy code are marked **Removed** when the code went with the legacy
plugin model, or kept as input to a port when its family has none yet.
Definitely resolved or obsolete findings were excluded from the review.

**Evidence basis:** the original scan of main
`5ec0ed68c158ba7b654d6b26ccc70a183f941a48`, reassessed against
`fe005b97526a9453381a8f6b8785929ed7ef5996` and the working-tree changes.
This is source-based evidence, not a new runtime qualification. Source locations
below are relative to `drasi-core/`; moved files were checked at their current
locations rather than treated as resolved.

**How to read these items:**

- **Present:** the limitation, compromise or workaround remains observable.
  This does not by itself establish a bug or mandate its replacement.
- **Partial:** related improvements exist; only the remaining concern is
  retained, not the part already fixed.
- **Uncertain:** an open design question or unresolved applicability needs
  evidence or a requirements decision before implementation.
- **Removed:** the code was removed with the legacy plugin model; the entry is
  kept so its anchor and history stay stable.
- **Related work:** an overlap, owning-area follow-up or plugin counterpart,
  not a claim that two entries describe the same defect.

Findings about legacy crates of families without a plugin inform their ports
([CW-44](#cw-44), [Reaction D-7](#reaction-d-7)). Working dependency adaptations remain review decisions,
not missing features. In particular, incompatible saved formats may be
explicitly refused under [CW-18](#cw-18); automatic migration of old state is
not a requirement.

<a id="code-review-core"></a>

### Core and shared value types

| ID | Status | Remaining finding | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-c01"></a>CR-C01 | Resolved | Aggregation APIs take `LazySortedSetStore` instead of the broader `ResultIndex`; the narrowing TODOs are gone. | `core/src/evaluation/functions.rs:92`; `core/src/evaluation/functions/aggregation/lazy_sorted_set.rs:39` | [CW-69](#cw-69): API curation |
| <a id="cr-c02"></a>CR-C02 | Uncertain | Broader middleware dependency injection is not demonstrably implemented. The factory moved to `core-types` and its TODO disappeared, but `create()` still receives only configuration. `process()` receives an element index, and factories can capture dependencies; neither proves the broader evaluator/dependency proposal complete. | `core-types/src/interface/source_middleware.rs:23-38` | [CW-72](#cw-72): explicit services and capabilities |
| <a id="cr-c03"></a>CR-C03 | Present | Change evaluation still constructs empty query variables. The query-parameter TODO moved from `ContinuousQuery` into the shared evaluator rather than being implemented. | `core/src/query/evaluator.rs:282` | - |
| <a id="cr-c04"></a>CR-C04 | Present | Duration ordering still treats each month as 30 days, with the questioning comments in all four comparisons. This is an approximation, not calendar-aware ordering. | `core/src/evaluation/expressions/binary/comparison.rs:211`, `336`, `484`, `609` | - |
| <a id="cr-c05"></a>CR-C05 | Uncertain | `collect` reversal still removes the first equal occurrence. The provisional comment remains; whether a different occurrence identity or ordering rule is required is not established. | `core/src/evaluation/functions/aggregation/collect.rs:109-116` | [CW-12](#cw-12): related aggregation investigations, not the same reported defect |
| <a id="cr-c06"></a>CR-C06 | Uncertain | Temporal averaging still covers durations, not broader date/time types. The comment questions whether averaging dates/times makes sense; no requirement for those types is established. | `core/src/evaluation/functions/aggregation/avg.rs:111-119` | [CW-12](#cw-12): related aggregation area |
| <a id="cr-c07"></a>CR-C07 | Uncertain | The question whether `drasi.stdevp` should be an aggregate remains. It is still a scalar function over a list. | `core/src/evaluation/functions/drasi/stdevp.rs:22-25` | [CW-135](#cw-135) (closed): its empty-list and NaN results |
| <a id="cr-c08"></a>CR-C08 | Uncertain | The custom map representation question moved to `core-types`. Objects still use `BTreeMap<String, VariableValue>`; the comment proposes no concrete replacement or demonstrated defect. | `core-types/src/evaluation/variable_value.rs:57` | [CW-69](#cw-69): public collection-type exposure |
| <a id="cr-c09"></a>CR-C09 | Uncertain | The positive/negative integer representation question also moved to `core-types`. `PosInt(u64)` and `NegInt(i64)` remain; the questioning comment does not establish that the representation is wrong. | `core-types/src/evaluation/variable_value/integer.rs:26-29` | [CW-69](#cw-69): deliberate public value contracts |
| <a id="cr-c10"></a>CR-C10 | Present | Element values still cannot preserve IANA timezone names. The shared representation omits them, and conversion back to evaluation values supplies `None`. | `core-types/src/models/element_value.rs:47`, `208` | [CW-18](#cw-18): value-format consequences if this representation changes |

<a id="code-review-lib"></a>

### Lib contracts and telemetry

| ID | Status | Remaining finding | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-l01"></a>CR-L01 | Removed | Removed with the legacy plugin model: the reaction bootstrap context no longer exists. | Formerly `lib/src/reactions/bootstrap_context.rs` | - |
| <a id="cr-l02"></a>CR-L02 | Partial | The new logging runtime counts full/closed transport losses, reports them and exposes `losses()`. The remaining uncertainty is their registered/exported metrics integration: no binding was found in that logging path. Generic `drasi.queue.drops` does not prove this binding. Lost logs are no longer wholly uncounted. | `lib/src/observability/log_runtime.rs:150-167`, `202-216`, `236-241`, `376-381`; `lib/src/observability/queues.rs:85` | [CW-23](#cw-23): loss visibility; [CW-26](#cw-26): metric boundaries |
| <a id="cr-l03"></a>CR-L03 | Resolved | State-error mapping preserves the typed cause and puts the supplied component type and ID into the error. | `lib/src/lib_core/component_ops.rs:99-114` | [CW-22](#cw-22): actual component context |

<a id="code-review-plugins"></a>

### Plugins and shared supporting crates

Entries citing `components/legacy/` describe retired code: they are inputs to
a port, not open defects in the build.

| ID | Status | Remaining finding | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-p01"></a>CR-P01 | Removed | Removed with the legacy plugin model: the legacy gRPC source's empty `request_bootstrap` response. Bootstrap providers are graph nodes. | `components/legacy/sources/grpc/src/lib.rs:817` | - |
| <a id="cr-p02"></a>CR-P02 | Partial | Shared PostgreSQL origin/type/logical-message handling remains incomplete as an emitted/represented capability. Origin and type now receive strict structural validation but still return `Ok(None)`; logical messages remain skipped. Retain the omissions, not an absence of strict validation. | `components/postgres-common/src/pgoutput.rs:191-198`, `275-283`, `424-426` | [CW-112](#cw-112): related PostgreSQL work; shared code is not ordinary-only |
| <a id="cr-p03"></a>CR-P03 | Present | The shared PostgreSQL binary-numeric converter still calls its algorithm simplified, reconstructs a decimal from base-10000 digits and maps numeric NaN to `Decimal::ZERO`. It is not a complete PostgreSQL numeric representation. | `components/postgres-common/src/pgoutput.rs:919-978` | [CW-112](#cw-112): related PostgreSQL work; shared decoder |
| <a id="cr-p04"></a>CR-P04 | Present | Shared PostgreSQL SASL preparation still only escapes `=` and `,`. Moving the helper into `postgres-common` did not implement full string preparation. | `components/postgres-common/src/scram.rs:168-171` | [CW-112](#cw-112): related PostgreSQL connection work |
| <a id="cr-p05"></a>CR-P05 | Uncertain | COPY format-code parsing remains deferred. `CopyBothResponse` ignores its body because replication uses a known format. This is a conditional extension concern, not proof that supported replication needs variable formats. | `components/postgres-common/src/protocol.rs:587-601` | [CW-112](#cw-112): related PostgreSQL scope |
| <a id="cr-p06"></a>CR-P06 | Present | Kubernetes CRD support is future work for the port: the legacy shared supported-kind whitelist covered only the listed core/apps resources. | `components/legacy/common/kubernetes-common/src/config.rs:141-149` | [CW-44](#cw-44): Kubernetes port scope, not a promise to add CRDs |
| <a id="cr-p07"></a>CR-P07 | Uncertain | Kubernetes bootstrap-specific concurrency/timeout settings were a future extension of an empty configuration in the legacy provider; decide them in the port. | `components/legacy/bootstrappers/kubernetes/src/config.rs:17-26` | [CW-44](#cw-44): bootstrap provider scope |
| <a id="cr-p08"></a>CR-P08 | Resolved | SQL Server connections offer only SQL logins and Entra ID access tokens, so no unimplemented Windows or Azure AD branch remains; Entra ID tokens for the SQL Server reaction come from activation credentials ([SP-10](#sp-10)). | `components/mssql-common/src/client.rs:59-76` | - |
| <a id="cr-p09"></a>CR-P09 | Removed | Removed with the legacy plugin model: the application source and reaction crates and their flattened property maps. The built-in application components have typed configuration. | Formerly `components/sources/application`, `components/reactions/application` | - |
| <a id="cr-p10"></a>CR-P10 | Present | Garnet's serialization-efficiency TODO remains: directly serialize Redis values instead of going through `StoredElement`. | `components/indexes/garnet/src/storage_models.rs:22` | [CW-32](#cw-32): measured serialization cost |
| <a id="cr-p11"></a>CR-P11 | Present | The legacy MCP reaction removed results by linear search; a port should use stable keys. | `components/legacy/reactions/mcp/src/mcp.rs:823` | [LR-10](#lr-10) |
| <a id="cr-p12"></a>CR-P12 | Present | The legacy MCP reaction's CORS origins were not configurable; a port should make them configurable. | `components/legacy/reactions/mcp/src/mcp.rs:921-922` | [LR-10](#lr-10) |
| <a id="cr-p13"></a>CR-P13 | Removed | Removed with the legacy plugin model: Event Grid's standalone packaging debt. A port follows the plugin packaging model. | `components/legacy/reactions/eventgrid/Cargo.toml` | [LR-05](#lr-05); [DX-1](#dx-1) |
| <a id="cr-p14"></a>CR-P14 | Removed | Removed with the legacy plugin model: the legacy HTTP reaction's standalone packaging TODOs. | `components/legacy/reactions/http/Cargo.toml` | [DX-1](#dx-1) |
| <a id="cr-p15"></a>CR-P15 | Removed | Removed with the legacy plugin model: the legacy gRPC reaction's standalone packaging `FIXME(#575)`. | `components/legacy/reactions/grpc/Cargo.toml` | [DX-1](#dx-1) |
| <a id="cr-p16"></a>CR-P16 | Present | The legacy platform reaction reused source timestamps as dispatcher/router placeholders instead of measured phases; a port reports measured phases. | `components/legacy/reactions/platform/src/transformer.rs:30-37`, `46-79` | [LR-11](#lr-11); [CW-26](#cw-26) |
| <a id="cr-p17"></a>CR-P17 | Removed | Removed with the legacy plugin model: the redb state store and its leaked table names. | `components/legacy/state_stores/redb/src/provider.rs` | - |
| <a id="cr-p18"></a>CR-P18 | Removed | Removed with the legacy plugin model: the redb WAL. Stored formats that are no longer read are refused (`DesiredInstance` format 3, redb configuration store formats 9 and 10). | `components/legacy/wals/redb/src/provider.rs` | [CW-18](#cw-18) |
| <a id="cr-p19"></a>CR-P19 | Removed | Removed with the legacy plugin model: the legacy FFI state-store proxy. Component state commits batches of mutations atomically. | `components/legacy/plugin-sdk/src/ffi/state_store_proxy.rs` | - |

<a id="code-review-tradeoffs"></a>

### Retained tradeoffs and dependency workarounds

These are not automatically proposed changes. Several deliberately preserve
safety or compensate for an external API; decide whether replacement is needed
before treating them as implementation work.

| ID | Status | Remaining compromise | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-k01"></a>CR-K01 | Removed | Removed with the legacy plugin model: the legacy loader. Plugin libraries are also process-pinned, by design. | Formerly `components/host-sdk/src/loader.rs` (legacy branch) | - |
| <a id="cr-k02"></a>CR-K02 | Removed | Removed with the legacy plugin model: the legacy SDK's retained plugin runtime. | `components/legacy/plugin-sdk/src/lib.rs:560-575` | - |
| <a id="cr-k03"></a>CR-K03 | Removed | Removed with the legacy plugin model: the legacy Source/Reaction callback contexts. | Formerly `components/host-sdk/src/proxies/` | - |
| <a id="cr-k04"></a>CR-K04 | Removed | Removed with the legacy plugin model: the legacy reaction proxy's result forwarder and retained calls. | Formerly `components/host-sdk/src/proxies/reaction.rs`, `retained_call.rs` | [CW-17](#cw-17) |
| <a id="cr-k05"></a>CR-K05 | Removed | Removed with the legacy plugin model: the legacy proxies' serialized drop worker. | Formerly `components/host-sdk/src/proxies/drop_worker.rs` | [CW-17](#cw-17) |
| <a id="cr-k06"></a>CR-K06 | Removed | Removed with the legacy plugin model: the legacy host's logging callback fallback. Plugin logging uses the logging extension and `set_max_log_level`. | Formerly `components/host-sdk/src/callbacks.rs` | [CW-24](#cw-24) |
| <a id="cr-k07"></a>CR-K07 | Present | HTTP XML-to-JSON conversion moved into `http-common` but retains the simplified object/attribute/`_text`/array projection. Parsing fixes do not make it a full XML data model. | `components/http-common/src/content.rs:165-173` | - |
| <a id="cr-k08"></a>CR-K08 | Present | Adaptive batching estimates backlog from throughput instead of measuring queued messages. The shared network helper keeps the heuristic. | `components/network-common/src/batching/adaptive.rs:92-140` | [CW-26](#cw-26): measurement boundaries; not evidence that plugin queue metrics are absent |
| <a id="cr-k09"></a>CR-K09 | Present | Automatic numeric timestamp units still use magnitude thresholds. Explicit format selection is the alternative; this is not a claim that all timestamps are decoded incorrectly. | `components/mapping-common/src/engine.rs:654-668` | - |
| <a id="cr-k10"></a>CR-K10 | Present | Garnet's next sorted-set lookup loads every member to merge buffered mutations. It still relies on aggregation-group sets being typically small rather than performing a targeted next-member query. | `components/indexes/garnet/src/result_index.rs:167-174` | [CW-32](#cw-32): measured rescanning cost |
| <a id="cr-k11"></a>CR-K11 | Partial | The DrasiLib configuration helper that assumed persistence without a provider was removed with `StorageBackendConfig`. Garnet's declared `durability` option still assumes the server's persistence is configured; nothing verifies it (undeclared, Garnet counts as volatile). | `components/indexes/garnet/src/provider/factory.rs:62-110` | [CW-77](#cw-77): Garnet semantic coverage; [CW-148](#cw-148) replaces `durability` with `persistent` |
| <a id="cr-k12"></a>CR-K12 | Present | RocksDB per-column-family buffer sizes remain fixed after construction even when the manager's overall budget changes. | `components/indexes/rocksdb/src/options.rs:27-35` | [CW-29](#cw-29): distinguish backend buffers from queue budgets |
| <a id="cr-k13"></a>CR-K13 | Present | The legacy Neo4j source started timestamp-based CDC at the earliest cursor and filtered, a cost of the CDC API; a port should seek where the API allows. | `components/legacy/sources/neo4j/src/cdc.rs:95-98` | [CW-44](#cw-44) |
| <a id="cr-k14"></a>CR-K14 | Present | The legacy HERE traffic source supported only a `Now` start position; a port declares that it cannot replay. | `components/legacy/sources/here-traffic/src/config.rs:113-120` | [CW-44](#cw-44) |
| <a id="cr-k15"></a>CR-K15 | Removed | Removed with the legacy plugin model: the legacy MySQL source's single-lineage binlog ordering. | `components/legacy/sources/mysql/src/types.rs:180-187` | [MY-15](#my-15): failover in the MySQL source plugin |
| <a id="cr-k16"></a>CR-K16 | Present | The legacy dashboard matched rows by `id`/equality when row signatures were unknown; a port uses canonical row signatures. | `components/legacy/reactions/dashboard/src/websocket.rs:447-465` | [LR-08](#lr-08) |
| <a id="cr-k17"></a>CR-K17 | Removed | Removed with the legacy plugin model: `SourceBase` WAL replay. Durable admission replays from its journal in bounded pages. | Formerly `lib/src/sources/base.rs` | [CW-29](#cw-29) |
| <a id="cr-k18"></a>CR-K18 | Removed | Removed with the legacy plugin model: `SourceBase` broadcast mode. | Formerly `lib/src/sources/base.rs` | - |
| <a id="cr-k19"></a>CR-K19 | Resolved | The SDK writes JSON Schema, including the `x-ui:*` hints, itself, with no schema dependency to work around. | `components/plugin-sdk/src/config.rs:1090` (`json_schema`) | - |
| <a id="cr-k20"></a>CR-K20 | Removed | Removed with the legacy plugin model: the `drasi-ffi-primitives` proxy macro. | `components/legacy/ffi-primitives/src/macros.rs:80-87` | - |
| <a id="cr-k21"></a>CR-K21 | Present | Date parsing appends a day because the dependency cannot directly parse `YYYYMM`. Date support is implemented; only the dependency workaround remains relevant. | `core/src/evaluation/functions/temporal_instant/parse.rs:68-72` | - |

<a id="code-review-tests"></a>

### Test gaps and misleading comments

Test changes belong with [Testing and qualification](#testing-and-qualification).
Documentation mismatches below are not missing implementations.

| ID | Status | Remaining finding | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-t01"></a>CR-T01 | Present | The three identified join tests still do not assert emitted joined rows. Their status-only compromise remains after working-tree edits. This is not a claim that other tests lack join coverage. | `lib/src/queries/tests/joins.rs` | [CW-77](#cw-77): related query-plugin semantic coverage; [CW-13](#cw-13): result-based reproductions |
| <a id="cr-t02"></a>CR-T02 | Removed | Removed with the legacy plugin model: the legacy stored-procedure reactions' container-retry helpers. | `components/legacy/reactions/storedproc-{mysql,postgres}/tests/` | [CW-37](#cw-37) |
| <a id="cr-d01"></a>CR-D01 | Removed | Removed with the legacy plugin model: the `SourceBase` comment and the plugin source adapter. | Formerly `lib/src/sources/base.rs`, `lib/src/computation/v1/plugin_source.rs` | - |
| <a id="cr-d02"></a>CR-D02 | Removed | Removed with the legacy plugin model: the legacy HTTP reaction's checkpoint documentation. | `components/legacy/reactions/http/src/standard_loop.rs` | - |

<a id="code-review-paths"></a>

### Adjacent unimplemented code paths

These were separate from comment findings in the original report and remain so.

| ID | Status | Remaining finding | Current evidence | Related work |
|---|---|---|---|---|
| <a id="cr-a01"></a>CR-A01 | Resolved | Unary `Exists` evaluation returns `EvaluationError::UnsupportedExpression("EXISTS")` instead of `todo!()`; neither parser builds it. | `core/src/evaluation/expressions/tests.rs:182` | [CW-22](#cw-22): classify public-path panic reachability |
| <a id="cr-a02"></a>CR-A02 | Partial | PostgreSQL TRUNCATE still does not produce graph row removals or a reset. Replication permanently rejects selected-table TRUNCATE and requires erase, re-add and bootstrap; unselected tables can be ignored. Explicit rejection is safer but does not implement selected-table recovery. | `components/postgres-common/src/capture/transaction.rs:240-267` | [Source D-9 follow-up](#pg-truncate-reset): exact reset gap; [CW-92](#cw-92): downstream reset coordination |

Close an investigation with code/test evidence or an explicit requirements
decision. For a deliberate limitation or dependency workaround, record the
supported contract and replacement decision rather than inventing a missing
feature. Keep partial-resolution evidence when an item is moved into an
implementation or qualification entry.

<a id="closed-entries"></a>

## Closed entries

Resolved entries keep their anchors so that links keep working.

| Entry | Resolution |
|---|---|
| <a id="cw-63"></a>CW-63: remove the remaining old plugin support | The legacy ABI, loader, proxies, callbacks, graph adapters (`legacy_source`, `legacy_reaction`, `legacy_index`, `legacy_resources`), static registrations and SDK are removed; the host loads one plugin family and refuses any other library as an "unsupported plugin ABI". The capabilities the old model had are in the plugin model: nested configuration schemas and references at any depth ([Source X-03](#source-x-03)), presentation and build provenance (`info_v1`), bootstrap factories in kind listings, log-level changes after load (logging extension, `set_max_log_level`), configurable I/O workers (`PluginDefinition::with_io_workers`, `DRASI_PLUGIN_WORKERS`), component state, durable admission and subscriber progress. Components name their inputs through `InputBinding`s and output aliases, so no component directory service is needed. The SDK's lenient bare-row snapshot decoding went with the legacy SDK. |
| <a id="cw-80"></a>CW-80: retire the linked query runtime entry points | `ContinuousQueryFactory::default()`, `drasi/continuous-query`, DrasiLib's `middleware-*` features and `default_middleware_registry()` are removed; queries run only through the query plugin (`PluginLibrary::query_factory`, `drasi.query/continuous`), and middleware comes from `drasi_continuous_query::default_middleware_registry()`. `ContinuousQueryModel` survives only as a `#[cfg(test)]` fixture for drasi-lib's unit tests (`graph::query::fixture::test_query_factory()`). The query plugin gaps found during the port were closed and their tests re-enabled. Drasi Server's use moves in [Phase 2](#phase-2). |
| <a id="cw-104"></a>CW-104: the fixed startup hold for late progress bindings | A producer's progress is its own port view, which needs no binding from its subscribers, and a producer never waits for a subscriber at start. Subscribing a query to a running producer binds only the new edge ([`qos_late_subscribers.rs`](../tests/pipes/qos_late_subscribers.rs), [`port_progress/tests.rs`](../src/graph/engine/port_progress/tests.rs)). |
| <a id="cw-112"></a>CW-112: the legacy PostgreSQL source's replaced-database detection, outage handling and bootstrap warnings | The legacy source is removed. The PostgreSQL source plugin binds its cursors to the database's system identifier and name and reconnects with bounded backoff; its bootstrap provider is a graph node serving only its own source's edge. Moving the tutorials to it is [Phase 2](#phase-2). |
| <a id="cw-113"></a>CW-113: query names in legacy reaction results | The legacy reaction host is removed. Reactions name their inputs by operator-chosen output aliases (`outputs`), which do not change when a query is renamed. |
| <a id="cw-117"></a>CW-117: legacy sources declaring whether they can replay | The legacy `Source` trait and its `supports_replay()` default are removed. Plugins claim output identity and replay in their declaration (`Factory::declare`), and the graph checks a persistent query's inputs against it. Families without a plugin declare it when ported ([CW-44](#cw-44)). |
| <a id="lr-01"></a>LR-01: move application consumers and retire the legacy application reaction | The application source, reaction and bootstrap provider are DrasiLib built-in components (`drasi_lib::application`); examples and tests use them, and the legacy crates are removed. |
| <a id="lr-12"></a>LR-12: retire the snapshot-test reaction | Removed with the legacy ABI; the capture reaction and plugin fixtures cover the snapshot-reader and initialization-failure paths. |
| <a id="sms-08"></a>SMS-08: the injection gap in the legacy SQL Server reaction | The legacy reaction is removed. The SQL Server stored-procedure reaction accepts only parameter templates (`drasi_template_common::validate_parameter_only`). |
| <a id="spg-06"></a>SPG-06: remove the format-1 PostgreSQL delivery handler | `PostgresDeliveryHandler` and its `public.drasi_delivery_stream_v1` table creation are removed from `postgres-common`; only the format-4 progress table remains. |
| <a id="cw-135"></a>CW-135: `drasi.stdevp` panicking on an empty list or NaN | `drasi.stdevp` returns 0 when no numeric value is left (as Cypher's `stDevP` does over no values) and NaN for NaN input; `core/src/evaluation/functions/drasi/tests/stdevp.rs` tests both. |
| <a id="source-x-08"></a><a id="reaction-x-13"></a>Source X-08, Reaction X-13: panics on plugin entry paths and lost export errors | A failed or panicking plugin definition reaches the Host as `plugin definition failed: …` (`export_plugin!`, `host-sdk/src/plugins/library.rs`), and every plugin crate denies `expect`, `panic!` and `unreachable!` outside tests through Clippy. |
| <a id="pg-20"></a>PG-20: the PostgreSQL source's mode model and metadata | The component carries its mode as the `SourceMode` enum (`sources/postgres/src/component.rs`), with no impossible `Option` combination, and builds its metadata without `expect`. |
| <a id="sq-10"></a><a id="sq-11"></a>SQ-10, SQ-11: untyped SQLite source errors | Schema, position and configuration failures are typed `SourceFailure`s (`SchemaChanged`, `PositionUnavailable`, `Unsupported`) across `sqlite-common` (`schema.rs`, `capture/journal.rs`, `capture/identity.rs`, `capture/subscribers.rs`, `lib.rs`). |
| <a id="ni-03"></a>NI-03: the SSE reaction's own pause gate, exposure rule and token check | The SSE reaction uses `network-common`'s `RequestGate`, `validate_exposure` and `authorize_token` (`cc45be5d`); the template helper set is one definition in `template-common`. |
| <a id="bs-01"></a>BS-01: the bridge reaction's fixed retry delay | The bridge reaction retries through `drasi_contracts::runtime::reconnect` with jittered backoff until `limits.retryBudgetMs` runs out; `retryAttempts` is refused; a stop during a retry wait releases the link (`383c461e`, `3a830bbc`). |
| <a id="bs-20"></a>BS-20: `expect`s and untyped errors in the bridge reaction | No `expect` remains outside tests in the bridge reaction and `bridge-common`, errors keep their cause, and `wait_drained` waits on the dequeue signal instead of polling (`bridge-common/src/receiver.rs`). |
| <a id="cw-127"></a>CW-127: copies that had drifted apart | Each behaviour has one shared implementation (template routing, template checks, stored-procedure update checks, ingress refusal status, backoff, JSON element values). The SQLite REST API keeps its own refusals by recorded decision: every 503 carries `Retry-After`, and an expired request deadline is 504 because the write may already be committed (`components/sources/sqlite/DESIGN.md`; `a_stopping_source_refuses_with_retry_after` in `sqlite-common/src/rest_api.rs`). |
| <a id="cw-86"></a>CW-86: the MySQL test helper's self-tests run three times | The repeated helper belonged to the legacy MySQL stored-procedure crate, now reference material in `components/legacy`, outside the workspace build. The plugin's `tests/live.rs` has no helper self-tests. |
| <a id="pg-13"></a>PG-13: pair the PostgreSQL source and its initial-data providers through the coordinator | The source declares `HostServices::bootstrap_coordination` and a coordination protocol (`drasi_postgres_common::capture::coordination`) for every mode; its coordinator opens each provider from the source's own identity, settings and activation credentials; the paired factories take no configuration (`PairedBootstrapFactory`), and the graph refuses a provider on a source without the same protocol when the edge binds (`lib/tests/recovery/bootstrap_binding.rs`). Porting the PostgreSQL container suites to the paired path is [CW-103](#cw-103). |
| <a id="my-16"></a>MY-16: pair the MySQL source and bootstrapper through the coordinator | The transactions source with `startFrom: snapshot` declares a coordination protocol (`drasi_mysql_common::capture::coordination`); its coordinator opens the snapshot from the source's own settings, binding and activation credentials, the paired factories take no configuration, and a provider on the wrong source is refused when the edge binds. SQL Server has the same pairing. |
| <a id="mk-01"></a><a id="ct-01"></a><a id="source-d-4"></a>MK-01, CT-01, Source D-4: a mock source plugin | `drasi-core/components/sources/mock` (`drasi-source-mock`) provides `drasi.standard/mock` and `drasi.standard/mock-bootstrap` with the legacy generators, interval management, injection behind `test-support`, a declared no-op erase, `DESIGN.md` and `CONFIGURATION.md`; crate tests and `components/host-sdk/tests/mock_source.rs` cover it linked and loaded. Decision (Source D-4): a separate plugin, keeping counter minimal. |
| <a id="br-01"></a>BR-01: Pause in the bridge source | Pause refuses new data with a retryable `Busy` and returns once no admission is in flight; receipts and control stay live. The sender retries a paused receiver until its `limits.retryBudgetMs` runs out ([BS-01](#bs-01)); `bridge-common/tests/bridge/integration.rs` covers both (`paused_receiver_refuses_new_data_as_busy_and_keeps_control_live`, `a_receiver_paused_longer_than_the_retry_budget_fails_the_input`). |
| <a id="cw-98"></a><a id="source-d-1"></a><a id="reaction-d-1"></a>CW-98, Source D-1, Reaction D-1: Erase for plugins that own nothing or own shared state | A component's state lives as long as the component: every deletion (an apply that omits it, a merge or partial-edit removal, `remove_component`, `remove_*_by_*`) disposes it with `StateIntent::Erase`, with no directive and no `erases_owned_state` check. DrasiLib and the Host erase what they keep for it (processing state, checkpoints and progress, its cursors on durable journals, its admission journal, delivery progress and transactional state, component state), and a plugin or component that owns nothing completes Erase as a no-op (the SDK's and `passive_component_lifecycle!`'s `dispose`); `erases_owned_state` now only declares that the plugin also owns external state. A removed store's declaration deletes nothing. The conformance kit runs Erase twice for every plugin (`testing::erase`); kit adoption is [Source X-02](#source-x-02). |
| <a id="cw-125"></a>CW-125: seed and change a DrasiLib instance from a graph definition | `GraphDefinition` (`drasi-contracts`) is one YAML document for a whole graph. The builder seeds from it (`with_definition`, `with_definition_yaml`, `with_definition_file`, `with_application_component`, `with_parameters`); an existing instance previews, applies or merges one (`preview_definition`, `apply_definition`), exports its normal form (`export_definition`, `normalize_definition`) and serves its schema (`definition_schema`). Every change is diffed into one journalled configuration change (`configuration_changes`). Tests: `lib/tests/management/apply_definition.rs`, `definition_compile.rs`, `lib-integration-tests/tests/definition_seeding.rs` and the Host SDK `definition_corpus`. |
| <a id="cw-137"></a>CW-137: a plugin reaction with delivery tracking reading a query replay | `drasi.lib/query-replay` and `CheckpointedReaction` are removed: results leave a graph only through reactions, and a reaction, application or plugin, gets its inputs' current contents at every start through a snapshot input, so no reaction records a replay position. |
| <a id="ct-02"></a>CT-02: let the counter be removed with erase | Every deletion requests Erase whether or not the factory declares `erases_owned_state`, and the counter, which owns no state, completes it as a no-op ([CW-98](#cw-98)). |
| <a id="cw-143"></a>CW-143: decide what a Reset erases for a kind that cannot rebuild its state | Decided 12 December 2026 (option 1): a Reset erases the component's own state and keeps graph-owned data (spec 7.3). The object it replaces is disposed with `DisposeReason::Replacement` and `StateIntent::Erase` (`graph::engine::replaced_state`): the plugin erases its owned and external state, the Host its component state and processing state, and a delivery reaction only its transactional business state (`DeliveryRunner::erase_business_state`); its input positions and delivery progress, output sequence and incarnation, source progress, admission journal and the state committed with that journal are kept. A reset the factory carries out itself (it supports state reconstruction) and a rebootstrap keep everything. Tests: `lib/tests/management/reset.rs`, `managed_identity/updates.rs`, `update_plan/tests.rs`, `delivery/tests/transactional.rs`. |
