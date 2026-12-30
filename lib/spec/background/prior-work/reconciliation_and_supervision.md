# Reconciliation and lifecycle supervision: prior work

Sources (status: "opened" means the primary page or PDF text was read; "search result only" means it was not):
- [S1] Kubernetes community, "Writing Controllers" (sig-api-machinery), current. https://github.com/kubernetes/community/blob/master/contributors/devel/sig-api-machinery/controllers.md — opened
- [S2] Kubernetes community, "API Conventions" (sig-architecture), current. https://github.com/kubernetes/community/blob/master/contributors/devel/sig-architecture/api-conventions.md — opened (first ~100k chars)
- [S3] Kubernetes docs, "Garbage Collection", current. https://kubernetes.io/docs/concepts/architecture/garbage-collection/ — opened
- [S4] Kubernetes docs, "Server-Side Apply", current. https://kubernetes.io/docs/reference/using-api/server-side-apply/ — opened (first ~100k chars)
- [S5] Kubernetes docs, "Pod Lifecycle", current. https://kubernetes.io/docs/concepts/workloads/pods/pod-lifecycle/ — opened, but the termination section was cut off in the read; termination details below are NOT confirmed from page text
- [S6] Sun, Ma, Gu, Ma, Chajed, Howell, Lattuada, Padon, Suresh, Szekeres, Xu, "Anvil: Verifying Liveness of Cluster Management Controllers", OSDI 2024. https://www.usenix.org/conference/osdi24/presentation/sun-xudong (PDF https://www.usenix.org/system/files/osdi24-sun-xudong.pdf) — opened (full text)
- [S7] Sun, Luo, Gu, Ganesan, Alagappan, Gasch, Suresh, Xu, "Automatic Reliability Testing for Cluster Management Controllers" (Sieve), OSDI 2022. https://www.usenix.org/conference/osdi22/presentation/sun (PDF https://www.usenix.org/system/files/osdi22-sun.pdf) — opened (full text)
- [S8] Gu, Sun, Zhang, et al., "Acto: Automatic End-to-End Testing for Operation Correctness of Cloud System Management", SOSP 2023. https://cs.cornell.edu/~legunsen/pubs/GuETAlActoSOSP23.pdf — opened (full text)
- [S9] Liu, Lim, Beckett, Godfrey, "Kivi: Verification for Cluster Management", arXiv 2023. https://arxiv.org/abs/2311.02800 — opened (abstract only)
- [S10] HashiCorp, "The lifecycle meta-argument" (Terraform), current. https://developer.hashicorp.com/terraform/language/meta-arguments/lifecycle — opened
- [S11] HashiCorp, "terraform plan command", current. https://developer.hashicorp.com/terraform/cli/commands/plan — opened
- [S12] AWS, "Understand update behaviors of stack resources" (CloudFormation), current. https://docs.aws.amazon.com/AWSCloudFormation/latest/UserGuide/using-cfn-updating-stacks-update-behaviors.html — opened
- [S13] Ericsson / erlang.org, "Supervisor Behaviour" (OTP Design Principles), current. https://www.erlang.org/doc/system/sup_princ.html — opened
- [S14] freedesktop.org, "systemd.unit" manual page, current. https://www.freedesktop.org/software/systemd/man/latest/systemd.unit.html — opened (first ~100k chars)

## Kubernetes: controller pattern, status, deletion, termination, concurrency

### Takeaway
Kubernetes states its controller rules plainly: act on the current level of state, not on events; record what you last acted on (`observedGeneration`); report observations as conditions, not as a phase enum; block deletion with finalizers; and resolve write races with a version check (`resourceVersion`) or per-field ownership (server-side apply).

### Cited Findings
- Controllers must be "level-driven, not edge-driven": the controller may be inactive for a while, so it cannot assume it saw every change; it should record the state it last acted on in status — [S1]
- One item at a time: a work queue ensures no two workers handle the same item at once; events for different resource types arrive in no guaranteed order — [S1]
- Wait for caches to sync before acting; "be careful when deleting based on an object's absence" (acting before the cache is full) — [S1]
- Plan for more than one active controller copy even under leader election ("very unlikely" but possible) — [S1]
- Return an error to requeue; if a periodic resync is skipped after a failure, that item may never be retried — [S1]
- Set `status.observedGeneration` to `metadata.generation` once processed so clients know the change was seen; use a per-condition `observedGeneration` when another controller owns the object — [S1], [S2]
- `generation` is "set by the system and monotonically increasing, per-resource"; spec is desired state, status is observed state; PUT/POST ignore status, which has its own `/status` subresource and separate authorisation — [S2]
- "The system is level-based rather than edge-triggered"; spec fields have declarative names and represent desired state, "not actions intended to yield the desired state"; skipped intermediate spec values are fine — [S2]
- Conditions: list keyed by `type`; `status` is True/False/Unknown (missing = Unknown); `reason` (CamelCase, required), `message`, `lastTransitionTime`, `observedGeneration`; "conditions are observations and not, themselves, state machines"; `phase` enums are deprecated because adding a value is a breaking change — [S2]
- Optimistic concurrency: `resourceVersion` is opaque; a write with a stale value fails with HTTP 409 Conflict; the client re-reads, reapplies and retries — [S2]
- Server-side apply: the server tracks which manager owns each field (`managedFields`); applying a different value to a field owned by another manager is a conflict unless forced (force transfers ownership); removing a field from your applied intent deletes it only if no other manager owns it — [S4]
- Owner references: deleting an owner cascades to dependants. Foreground: server sets `deletionTimestamp`, adds the `foregroundDeletion` finalizer, owner stays visible until dependants with `blockOwnerDeletion=true` are gone. Background (default): owner goes at once, collector removes dependants later. Orphan: dependants are left behind. Cross-namespace owner references are disallowed — [S3]
- A finalizer is a key that holds a deletion-marked object until named cleanup completes — [S3]
- Pod termination (not confirmed from page text, see status note): `deletionTimestamp` set; grace period `terminationGracePeriodSeconds` default 30 s; preStop hook runs, then SIGTERM; removal from service endpoints runs at the same time; SIGKILL after the grace period; a still-running preStop gets a one-time 2 s extension; crash restarts back off from 10 s, doubling, capped at 5 min — [S5]

### Inferences
- `generation`/`observedGeneration` is the minimal mechanism for "the controller has seen intent N", separate from "intent N is achieved" (a condition with matching `observedGeneration`).
- Foreground deletion is "drain/cascade with the owner visible"; orphan maps directly to an orphan removal policy.

### Gaps
- I did not open the finalizer or immutable-field pages; the claim that immutable fields force replacement is supported only by Anvil's bug report (an update to immutable StatefulSet fields is always rejected, so reconciliation never finishes) [S6].

## Verification and testing of controllers

### Takeaway
Anvil gives a precise, reusable liveness property (ESR) and the fairness assumptions needed to prove it; Sieve and Acto give a taxonomy of how real controllers fail and generic oracles that catch those failures without hand-written assertions.

### Cited Findings
- ESR, formally: for all d, □(□desire(d) ⇒ ◇□match(d)); equivalently model ⊨ ∀d. □desire(d) ↝ □match(d). In words: if the desired state stops changing, the system eventually matches it and stays matched — [S6]
- ESR splits into progress (eventually match) and stability (once matched, stay matched unless desire changes); the outer □ means it holds from any point, whatever happened before; if desire never stops changing, ESR holds vacuously — [S6]
- Anvil's fairness assumptions: weak fairness on controller and environment actions (an action that stays enabled eventually happens); faults may happen any number of times but eventually stop (modelled as a weakly fair "disable-fault" action); competing controllers eventually stop overwriting the same object — [S6]
- Proof structure: lemma 1, the environment eventually becomes stable (no faults, no conflicts, desire fixed); lemma 2, from ANY state, in a stable environment, the controller leads to □match; combined by leads-to transitivity — [S6]
- Corner case: after a crash, a request for an older desire d1 may still be in flight when the restarted controller works on d2; they proved every request for an older desired-state version eventually leaves the network — [S6]
- Anvil is built on Verus (SMT-based verifier for Rust); it verified controllers for ZooKeeper, RabbitMQ and FluentBit; OSDI 2024 Best Paper — [S6]
- Bugs found by verification: (a) crash between scaling steps, restarted controller cannot continue (an intermediate-state liveness bug that Sieve's fault injection had missed); (b) controller kept updating immutable StatefulSet fields, always rejected, never converges; (c) safety bug: garbage collector had not yet removed an orphan object from an older desired state, so the controller decreased replicas; fixed by waiting for the collector; (d) liveness bug: two clusters' desired states mapped to the same child object name, so each controller undid the other forever (oscillation) — [S6]
- Anvil also proved a safety property by inductive invariants: replica count never decreases, via "no request in flight reduces replicas" — [S6]
- Testing tools found 70 bugs across 16 controllers where the system never reaches the desired state, 69% of their findings; ESR excludes all of these — [S6]
- Sieve's three perturbations: intermediate states (crash the controller after each update U1..Un within one reconcile, then restart); stale states ("time travel": reconnect the controller to a lagging API server so it sees an older state; focus on deletions issued from stale views); unobserved states (hide notifications between N and a later N′ that cancels it, testing level-triggering) — [S7]
- Sieve oracles: differential comparison with a reference run of (1) end state, object counts and field values, and (2) summaries of create/delete operations per object over time, because buggy behaviour can end in a correct state; only 5 of 46 bugs showed as crashes or errors — [S7]
- Sieve results: 46 new bugs in 10 controllers (11 intermediate, 19 stale, 7 unobserved, 9 indirect); 35 confirmed, 22 fixed; 3.5% false positives. Example: a MongoDB controller deleted all pods and volumes when a stale view showed a deletion timestamp; another must check object UIDs, not just names — [S7]
- Acto models operations as transitions between declared desired states D_i and checks S_i ⊨ D_i after each. Consistency oracle: compare the operator's view with the platform's view of whether the state matches. Differential oracle: from the level-triggering principle, reaching D_i from S_{i-1} and from the initial S_0 must give the same state; also rollback from an error state must restore S_{i-1} — [S8]
- Acto results: 56 new bugs in 11 operators; 32 undesired-state (operator stops reconciling before the desired state, with no error), 14 error-state, 10 recovery-failure. Oracle split: consistency 23, differential normal 25, differential rollback 10, plain error checks 14 — [S8]
- Acto finding: the common practice "only act when the system is stable" prevents racing operations but blocks rollback when the system is in an error state, causing permanent stuck states — [S8]
- Kivi model-checks Kubernetes controllers with SPIN on a reduced topology and found two new issues in Kubernetes controller code — [S9]

### Inferences
- ESR is a direct template for a Quint temporal property; Anvil's "faults and conflicting writers eventually stop" fairness is the minimum needed for it to be provable.
- "Converge from any state" (lemma 2) is a stronger and more useful target than "converge from the state the last apply left".

### Gaps
- I found no published TLA+/TLC model of a Kubernetes controller; Anvil uses TLA as its logic but proves in Verus (search result only: https://ajalab.github.io/posts/2025-08-09-formally-verifying-kubernetes-controllers).

## Infrastructure-as-code planners

### Takeaway
Terraform and CloudFormation classify every change per field as in-place, disruptive, or replacement, and make replacement ordering (create first or destroy first) an explicit policy.

### Cited Findings
- `terraform plan` refreshes remote state, compares config with prior state, and proposes create (+), destroy (-), update in place (~) or replace (-/+); a saved plan can be applied later; the docs say to "re-check the final non-speculative plan before applying" because things may have changed — [S11]
- `-refresh-only` records drift (changes made outside Terraform) without proposing config changes; `-replace=ADDRESS` forces replacement of a degraded object — [S11]
- Default replacement is destroy-then-create; `create_before_destroy` reverses it and propagates to dependencies (cannot be turned off on them) — [S10]
- `prevent_destroy` rejects any plan that destroys the object, but is not recorded in state, so deleting the config still destroys it — [S10]
- `replace_triggered_by` forces replacement when a referenced resource changes; `ignore_changes` excludes attributes from update planning; postcondition failure blocks changes to dependent resources — [S10]
- CloudFormation's three update behaviours: no interruption (same physical ID), some interruption, replacement (new physical ID). Replacement usually creates the new resource, repoints dependants, then deletes the old one. Which behaviour applies is defined per property per resource type — [S12]

### Inferences
- A per-field "update boundary" table (as in CloudFormation's per-property reference) is the declarative source the plan step needs.

### Gaps
- CloudFormation rollback-on-failure was not opened; Terraform's dependency-graph page was not opened.

## Supervision: Erlang/OTP

### Takeaway
OTP fixes start order, reverse stop order, bounded restarts, and an explicit choice of which siblings restart together.

### Cited Findings
- one_for_one restarts only the failed child; one_for_all stops the rest (right to left) and restarts all (left to right); rest_for_one restarts the failed child and those started after it — [S13]
- Children start in list order and stop in reverse order — [S13]
- Restart intensity: more than MaxR restarts in MaxT seconds (default 1 in 5) makes the supervisor stop all children and itself; the parent decides what next — [S13]
- Shutdown: `brutal_kill`, an integer timeout (shutdown signal, then kill), or `infinity`; default 5000 ms for workers — [S13]
- Restart types: permanent (always), transient (only on abnormal exit), temporary (never) — [S13]
- `auto_shutdown` with significant children: the supervisor exits when any or all significant children end by themselves; terminations the supervisor itself causes do not count — [S13]

### Gaps
- `gen_statem` and the "let it crash" principle were not opened.

## Service managers: systemd

### Takeaway
systemd keeps "needs" and "order" as separate relations, and gives several strengths of dependency that differ in how stop and failure spread.

### Cited Findings
- Wants= weak (dependant starts even if the wanted unit fails); Requires= strong (with After=, dependant does not start if the required unit fails; explicit stop/restart of the required unit propagates) — [S14]
- Requisite= fails at once if the unit is not already running; BindsTo= also stops the dependant when the bound unit stops unexpectedly; PartOf= propagates only stop and restart, one way; Upholds= keeps restarting listed units while this one is up, rate-limited; Conflicts= starting one stops the other — [S14]
- After=/Before= are ordering only; "Requirement dependencies do not influence the order in which services are started or stopped"; stop order is the reverse of start order; unordered units start in parallel — [S14]
- OnFailure= activates units on entering failed; StopWhenUnneeded= stops a unit when nothing active requires it — [S14]

### Gaps
- Job merging and transaction rules were not read in detail. Nomad and Borg/Omega were not researched (out of call budget); they are a gap.

## Ideas we could borrow

Invariants and rules (safety):
- I1. Observed-generation never exceeds the accepted generation, and never goes down — [S2]
- I2. A component's "ready" condition is valid only when its observed-generation equals the current accepted generation — [S1], [S2]
- I3. No effect is applied from a plan whose base generation is older than the current accepted generation (stale-plan check) — [S11], [S6] (in-flight old requests)
- I4. No removal is issued on the basis of absence from a view that has not caught up to the accepted generation — [S1], [S7]
- I5. Every child object has exactly one owner, and two different desired items never map to the same child identity — [S6] (name-clash oscillation), [S7] (UID not name)
- I6. A removal blocked by a finalizer-like hold never completes while a dependant that blocks it still exists — [S3]
- I7. Start follows dependency order and stop follows the reverse order; "needs" never implies order unless stated — [S13], [S14]
- I8. A replace that is create-before-destroy never leaves zero live instances; destroy-before-create never has two — [S10], [S12]
- I9. An update whose fields are marked replace-only is never attempted in place (otherwise it is rejected forever) — [S6], [S12]
- I10. Restarts per component within a window are bounded; exceeding the bound escalates rather than looping — [S13], [S5]

Liveness properties:
- L1. ESR: for every desired configuration d, if d stays accepted forever then eventually the running graph matches d and stays matched — [S6]
- L2. From any reachable state (including after a controller crash mid-apply), in a stable environment, the graph leads to a match — [S6]
- L3. Every accepted generation is eventually either observed and matched or reported with a reason it cannot be — [S1], [S8]
- L4. Every pending removal eventually completes or reports what blocks it — [S3]
- L5. Every in-flight action for an older generation eventually completes or is discarded — [S6]
- L6. From an error state, applying the previous configuration returns the graph to its previous state (rollback works) — [S8]
- Fairness to state: actions that stay enabled eventually run; faults and competing writers eventually stop — [S6]

Bug classes a test generator should aim at:
- B1. Intermediate state: crash the controller after each single effect of a multi-step apply, then restart — [S7], [S6]
- B2. Stale view: feed the controller an older snapshot after a newer one, especially before removals — [S7]
- B3. Unobserved state: drop events between a change and the change that cancels it — [S7]
- B4. Path independence: reach the same desired configuration from different starting configurations and compare results — [S8]
- B5. Rollback from error: apply a bad configuration, then the previous one, and check full recovery — [S8]
- B6. Silent stop: reconciler reports done while the state does not match (compare controller view with independent view) — [S8]
- B7. Oscillation: two desired items or two writers fighting over the same object — [S6]
- B8. Permanently rejected update (immutable field updated in place) — [S6]
- B9. Correct end state, wrong path: compare per-object create/delete histories, not only end state — [S7]
