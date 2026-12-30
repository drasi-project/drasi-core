# Formal models for component graphs, and how industry checks specs against code

Status key: **opened** = read this session; **search result only** = seen in a search listing; **not opened** = cited from known literature, not re-read (unverified detail).

## A. Which formal models fit a graph of components joined by runtime-owned channels?

### Takeaway
No single model covers everything. Kahn networks say when graph output is deterministic; Reo and BIP make the connector (our pipe) a formal thing outside components; I/O and interface automata state what each port side assumes; Chandy-Lamport defines a consistent restart point; Naiad and DBSP add progress and incremental-update meaning.

### Cited Findings
- **Kahn process networks.** Processes that only do blocking reads from unbounded FIFO channels compute a deterministic function of their input streams, whatever the scheduling. Determinism is lost if a process can test a channel for emptiness or merge two inputs in arrival order (nondeterministic merge). With bounded channels, writes must block, and the network can deadlock ("artificial deadlock") where the unbounded version would not; Parks showed buffers can be grown only when needed. — Kahn, "The Semantics of a Simple Language for Parallel Programming", IFIP 1974 (not opened); Parks, "Bounded Scheduling of Process Networks", UC Berkeley PhD thesis, 1995 (not opened).
- **Wright (Allen and Garlan).** A connector has named *roles* and *glue*, each a CSP process; a component *port* is also a CSP process. Attachment is legal when the port refines the role, and the connector is checked for deadlock freedom with FDR. — Allen and Garlan, "A Formal Basis for Architectural Connection", ACM TOSEM 6(3), 1997, https://doi.org/10.1145/258077.258078 (not opened).
- **Reo and constraint automata.** Coordination lives entirely in the connectors; components only read and write at their ends. Basic channels (Sync, LossySync, FIFO1, SyncDrain, AsyncDrain) compose into complex connectors; the semantics is given by constraint automata, whose product gives the meaning of the composed connector. — Arbab, "Reo: a channel-based coordination model for component composition", MSCS 14(3), 2004, https://doi.org/10.1017/S0960129504004153 (not opened); Baier, Sirjani, Arbab, Rutten, "Modeling component connectors in Reo by constraint automata", SCP 61, 2006, https://doi.org/10.1016/j.scico.2005.10.008 (not opened).
- **BIP (Behaviour, Interaction, Priority).** Components are automata with ports; *interactions* are sets of ports that fire together (rendezvous or broadcast); *priorities* choose among enabled interactions. Deadlock freedom is checked compositionally from component invariants plus interaction invariants (tool: D-Finder), which avoids building the full product. — Basu, Bozga, Sifakis, "Modeling Heterogeneous Real-time Components in BIP", SEFM 2006, https://doi.org/10.1109/SEFM.2006.27 (not opened).
- **I/O automata.** Every component is "input-enabled": it can never refuse an input. Composition matches outputs to inputs; refinement is trace inclusion. — Lynch and Tuttle, "An Introduction to Input/Output Automata", CWI Quarterly 2(3), 1989, https://groups.csail.mit.edu/tds/papers/Lynch/CWI89.pdf (not opened).
- **Interface automata.** The opposite choice: a component may refuse an input, which states an *assumption* about its environment. Two interfaces are compatible if some environment can avoid all illegal states; refinement is alternating simulation, so a refined component can be substituted without re-checking the system. — de Alfaro and Henzinger, "Interface Automata", FSE 2001, https://doi.org/10.1145/503209.503226 (not opened).
- **Statecharts.** Nested states, parallel regions, broadcast events; SCXML fixes a run-to-completion semantics. — Harel, "Statecharts", SCP 8, 1987 (not opened); W3C, "SCXML", 2015, https://www.w3.org/TR/scxml/ (not opened).
- **Typestate in Rust.** Lifecycle states as types make illegal transitions fail to compile, but only for a single owner, not for concurrent requests. — Cliffle, "The Typestate Pattern in Rust", 2019, https://cliffle.com/blog/rust-typestate/ (not opened).
- **Dataflow Model.** Separates what is computed, where in event time, when results are emitted (triggers, watermarks), and how later corrections relate to earlier results. — Akidau et al., "The Dataflow Model", PVLDB 8(12), 2015, https://doi.org/10.14778/2824032.2824076 (not opened).
- **Naiad / timely dataflow.** Every message carries a logical timestamp; a progress-tracking protocol gives each operator a *frontier*: a guarantee that no message earlier than it will arrive. This is the basis for "safe to commit up to here". — Murray et al., "Naiad: A Timely Dataflow System", SOSP 2013, https://doi.org/10.1145/2517349.2522738 (not opened).
- **DBSP.** Streams are sequences of changes (Z-sets with +/- weights); any query built from linear operators, integration and differentiation has an incremental version that is provably equal to recomputation. — Budiu et al., "DBSP: Automatic Incremental View Maintenance for Rich Query Languages", PVLDB 16(7), 2023, https://doi.org/10.14778/3587136.3587137 (not opened).
- **Data-trace types / stream types.** Types that state which reorderings of a stream do not matter, so parallel pipelines are provably equal to sequential ones. — Mamouras et al., "Data-Trace Types for Distributed Stream Processing Systems", PLDI 2019, https://doi.org/10.1145/3314221.3314580 (not opened); Cutler et al., "Stream Types", PLDI 2024, https://doi.org/10.1145/3656434 (not opened).
- **Chandy-Lamport snapshot.** Markers sent along FIFO channels record a *consistent cut*: no message is recorded as received but not sent. Flink's checkpoint barriers are a variant. — Chandy and Lamport, "Distributed Snapshots", ACM TOCS 3(1), 1985, https://lamport.azurewebsites.net/pubs/chandy.pdf (not opened).
- **Kubernetes-style reconcilers.** "Eventually stable reconciliation" is a liveness property: if the desired state stops changing, the actual state eventually matches it and stays there. Anvil proved this in Verus for real Rust controllers. — Sun et al., "Anvil: Verifying Liveness of Cluster Management Controllers", OSDI 2024, https://www.usenix.org/conference/osdi24/presentation/sun-xudong (not opened).

### Inferences
- Our ports and pipes are closest to Reo/BIP connectors: putting the QoS policy (lossy, FIFO, bounded, sync) in a named connector type, not in each component, is exactly the "coordination outside components" claim those models make.
- Bounded pipes with backpressure break Kahn's guarantees in a known way (artificial deadlock), and any arrival-order merge of two inputs breaks determinism. Both should be explicit properties in the pipes model.
- The choice between I/O automata (must accept every input) and interface automata (may refuse) is our choice of what a port does with data when its component is paused or stopped.

### Gaps
- No Part A source was opened this session (budget went to Part B, where facts change faster). Spot-check before quoting.

## B. How do industry teams write, check and connect specifications to code?

### Takeaway
Model checking design specs finds deep bugs cheaply. Linking spec to code is the hard part: at MongoDB, checking concurrent-server logs against an abstract spec failed, while generating tests from the spec succeeded. Trace validation later became practical (Cirstea et al. 2024; CCF in CI). Rust reference models with property tests (S3 ShardStore) lasted with a full team. Quint now ships spec-generated Rust tests (quint-connect) and a Lean proof backend (Veil, v0.35.0, Nov 2026).

### Cited Findings
**AWS (TLA+)**
- TLA+ was used on 10 large systems by 7 teams; engineers "from entry level to Principal" got useful results in 2 to 3 weeks. DynamoDB replication and group membership (939 lines of TLA+): "Found 3 bugs, some requiring traces of 35 steps". S3 background redistribution (645 lines of PlusCal) found 1 bug, plus a bug in the first proposed fix. EBS volume management (102 lines) found 3 bugs. Testing the code was judged "inadequate as a method to find subtle errors in design". — Newcombe et al., "How Amazon Web Services Uses Formal Methods", CACM 58(4), 2015, https://lamport.azurewebsites.net/tla/formal-methods-amazon.pdf (opened; the CACM page was blocked, read via Lamport's copy of the earlier technical-report version).

**AWS S3 ShardStore (lightweight formal methods in Rust)**
- Goal was not full verification but correctness that lasts as the code changes; correctness is split into independent properties, "each checked by the most appropriate tool"; "executable reference models" are the specification, checked against the implementation; prevented 16 issues reaching production, including crash-consistency and concurrency bugs; extended by "non-formal-methods experts". — Bornholt et al., SOSP 2021, https://www.amazon.science/publications/using-lightweight-formal-methods-to-validate-a-key-value-storage-node-in-amazon-s3 (opened: abstract page only). Full paper (not opened): Rust reference models in the same codebase, property-based tests comparing model and code, Shuttle/Loom for interleavings.

**MongoDB (eXtreme Modelling)**
- *Trace checking (MBTC) of the server's Raft-like replication* was abandoned after 10 weeks (two engineers: 4 weeks event tracing, 3 weeks updating RaftMongo.tla, 3 weeks of Python post-processing). Of 5 handwritten tests traced, only 1 passed; the other 4 exposed two spec-versus-code differences. Causes named: "complexities with concurrency and locking, discrepancies between our models and implementation, and incomplete support in TLC". Snapshotting state across threads needed locks; matching spec to code changed 252 of 345 lines and grew the state space from 42,034 to 371,368 states (2 s to 14 min). Post-processing logs risked hiding real bugs. Each further spec would cost almost as much as the first.
- Their advice: structure the spec like the code; one critical section per spec action; model easy-to-observe events; avoid state that is hard to snapshot.
- *Test generation (MBTCG) for Realm Sync's operational transform* succeeded. About 40 hours of work; TLC enumerated every behaviour for 3 clients on a 3-element array; 4,913 C++ tests generated; 100% branch coverage of the merge rules (86/86), against 21% for 36 handwritten tests and 92% after about 8 million AFL fuzz runs. The model also found a non-terminating merge case in the mature C++ code. — Davis, Hirschhorn, Schvimer, "eXtreme Modelling in Practice", PVLDB 13(9), 2020, https://arxiv.org/abs/2006.00915 (opened, full text).

**Trace validation and CCF**
- Trace validation as constrained model checking in TLC: the program logs only updates to spec variables (it may log only some variables), and TLC searches for a spec behaviour that matches the log. Applied to "several distributed programs", it found spec-versus-code discrepancies "in all cases". — Cirstea, Kuppe, Loillier, Merz, "Validating Traces of Distributed Programs Against TLA+ Specifications", arXiv 2404.16075, 2024, https://arxiv.org/abs/2404.16075 (opened: abstract).
- CCF ("smart casual verification"): TLA+ specs bound to the C++ code, with model checking plus trace-based testing; found six subtle bugs before production; integrated into CCF's CI. — Howard, Kuppe, Ashton, Chamayou, Crooks, NSDI 2025, https://arxiv.org/abs/2406.17455 (opened: abstract).

**Streaming and messaging specs**
- A public TLA+ repository of the Kafka replication protocol includes KafkaReplication, Kip101, Kip279, Kip320 (and a "FirstTry" version), AsyncIsr and FiniteReplicatedLog. KIP-101 and KIP-320 are known data-loss and divergence fixes. — hachikuji (Jason Gustafson), "kafka-specification", GitHub, https://github.com/hachikuji/kafka-specification (opened: file list only).
- Vanlightly's TLA+ model of Apache BookKeeper found a protocol bug and an implementation bug, including a fencing flaw between Pulsar brokers. — Vanlightly, "Detecting Bugs in Data Infrastructure using Formal Methods (TLA+ Series Part 1)", Splunk MaaS blog, 2021, https://medium.com/splunk-maas/detecting-bugs-in-data-infrastructure-using-formal-methods-704fde527c58 (search result only); spec at https://github.com/Vanlightly/bookkeeper-tlaplus (search result only).

**Quint tooling (verified against release notes, Dec 2026)**
- Releases: v0.31.0 (2026-02-27) added TLC as a `quint verify` backend (`--backend=tlc`), made the Rust backend the default for `quint run` and `quint test`, and added `--mbt` to it (Rust backend then limited to i64). v0.32.0 (2026-03-31) added `leadsTo`. v0.34.0 (2026-11-22) added `invariant` and `observation` definitions and big integers in the Rust backend. v0.35.0 (2026-11-27, latest) added `quint verify --backend veil`, with `--proofs <file>` to check "a Lean file that proves each invariant", `--symbolic` SMT checking, and invariant synthesis. `--mbt` for Veil is still UNRELEASED. — Informal Systems, Quint releases and CHANGELOG, https://github.com/informalsystems/quint/releases and https://github.com/informalsystems/quint/blob/main/CHANGELOG.md (opened).
- The changelog labels none of these as experimental; the only "experimental" tag is on `--mbt` when it first appeared in v0.20.0. (opened, same source). Inference: Veil/Lean is days old and should be treated as early, whatever the label says.
- MBT workflow: `quint run spec.qnt --mbt --n-traces=N --out-itf=traces/out.itf.json` writes ITF JSON traces, with `mbt::actionTaken` metadata on each state; a driver replays each action on the implementation and compares state. The manual Rust setup (with `itf-rs`) is marked deprecated: "Refer to the Quint Connect library if you are using Rust." A trace-validation page is "planned". — Quint docs, "Model-based testing", https://quint.sh/docs/model-based-testing (opened; quint-lang.org now redirects to quint.sh).
- quint-connect: a Rust crate. You implement a `Driver` trait that maps Quint actions to Rust calls and converts implementation state to spec state; `#[quint_test]` runs one named test, `#[quint_run]` replays many simulated traces; spec state is compared at every step. Examples: tic-tac-toe and two-phase commit. No version or release is shown on GitHub (Apache-2.0). — Informal Systems, https://github.com/informalsystems/quint-connect (opened).
- Veil is a Lean 4 framework: SMT-automated proofs with interactive Lean fallback. — Pîrlea, Gladshtein, Kinsbruner, Zhao, Sergey, "Veil: A Framework for Automated and Interactive Verification of Transition Systems", CAV 2025, https://ilyasergey.net/assets/pdf/papers/veil-cav25.pdf (search result only). Sources conflict on whether Veil supports liveness (a 2026 survey says no; Veil 2.0 material shows a liveness example).

**Rust-side tools (none opened this session)**
- Stateright model-checks Rust actor code directly (https://github.com/stateright/stateright); Kani does bounded model checking of Rust functions (https://github.com/model-checking/kani); Verus proves Rust code with SMT (https://github.com/verus-lang/verus); loom explores all interleavings of small tests (https://github.com/tokio-rs/loom); shuttle does randomized interleavings (https://github.com/awslabs/shuttle); turmoil and madsim give deterministic simulation of async Rust (https://github.com/tokio-rs/turmoil, https://github.com/madsim-rs/madsim), the approach FoundationDB, TigerBeetle and Antithesis use.

### Inferences
- MongoDB's split follows observability: small, pure logic took well to generated tests; a concurrent server against an abstract spec did not. Our pipes and lifecycle models are the small kind.
- Trace validation works only if the code emits events that match spec actions one to one. That is a design choice to make before trying it, not after.

### Gaps
- The full ShardStore and CCF papers were not opened; their tooling details above come from the abstracts plus prior knowledge.
- I found no public TLA+ specs of Kafka transactions, and no Vanlightly write-ups on Kafka or Pulsar beyond BookKeeper, in this session.
- quint-connect maturity (crates.io version, users) and whether it works with traces from TLC or Veil were not established.

## Ideas we could borrow

### Takeaway
Each of our seven models has a known relative with a standard list of properties. The cheapest useful next step is to run the existing checks in CI and generate Rust tests from the two smallest models with quint-connect; proofs (Apalache inductive invariants, then Veil/Lean) come last.

### Cited Findings
(a) Closest model and the properties that come with it:
- **Component lifecycle** → statecharts / I/O automata. Properties: only allowed transitions; every state reachable; no stuck state; "stop requested leads to stopped" (`leadsTo`, Quint v0.32). Decide input-enabled (I/O automata) versus refusing (interface automata) per state.
- **Start groups** → BIP interactions and priorities. Properties: all members start together or none; ordering by dependency; deadlock freedom checked compositionally (D-Finder style).
- **Reconciliation** → Kubernetes controller, Anvil's eventually stable reconciliation. Properties: if desired state stops changing, actual state eventually matches and stays; each step is idempotent.
- **Pipes** → Kahn FIFO channel and Reo channel types (FIFO, LossySync, Sync). Properties: in order, no duplication, no loss (or loss only where the channel type allows it), bounded capacity, plus the known artificial-deadlock risk with bounds.
- **Durable journal** → replicated-log specs (Kafka KIP-101/320 style). Properties: an acked entry is never lost; log is a prefix after restart; no holes; truncation only below a committed mark.
- **Subscriber catch-up** → high-watermark / consumer-offset logic plus Naiad frontiers. Properties: switching from replay to live gives no gap and no duplicate; catch-up eventually completes under fair progress.
- **Recovery chain** → Chandy-Lamport consistent cut (Flink barriers). Properties: restored state matches some real cut; no message counted as received but not sent; output after recovery extends output before.

(b) Staged path, cheapest first:
1. **Run every existing check in CI** (TLC via `quint verify --backend=tlc`, Quint v0.31+) and turn properties into `invariant` definitions (v0.34). Source: Quint CHANGELOG; CCF's CI integration (Howard et al.).
2. **Make one model the definition per area**, written to match code structure: one spec action per critical section, observable state only. Source: MongoDB lessons (Davis et al.).
3. **Generate tests from the spec** for pipes and lifecycle with quint-connect (`#[quint_run]` over many simulated traces). This is the MongoDB success pattern (4,913 tests, 100% branch coverage) and needs no log snapshotting. Source: Quint MBT docs; quint-connect; Davis et al.
4. **Larger random runs** with `quint run` (Rust simulator) beyond the TLC bounds; deterministic simulation (turmoil/madsim) plus loom/shuttle for real concurrency in pipes and the journal. Source: Bornholt et al. (ShardStore).
5. **Trace validation** of runtime event logs against journal, catch-up and recovery models, only after events are designed to match spec actions. Source: Cirstea et al.; Davis et al. (what goes wrong otherwise).
6. **Proofs for every graph size**: write inductive invariants (Apalache's inductive check, not opened this session), then prove them with Quint's Veil backend and Lean (`--backend veil --proofs`, v0.35.0, very new). Start with lifecycle and pipes. Source: Quint CHANGELOG; Veil CAV 2025.

### Inferences
- Steps 1 to 3 need only current Quint and one Rust crate.
- Liveness proofs (reconciliation converges, catch-up completes) are the least supported by current tools; Anvil/Verus is the only published Rust precedent found.

### Gaps
- Not checked: whether Quint's Veil backend handles the Quint features our models use (maps, sets of records, temporal properties); whether quint-connect can replay traces from TLC as well as from the simulator.
