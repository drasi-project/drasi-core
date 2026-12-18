# Kubernetes Source design

Construction and declaration validate configuration without contacting the
API server. Start creates the client, discovers each GVK and verifies
list/watch permissions inside the lifecycle deadline. A shared
`Reconnect` policy bounds transient startup retries. Invalid settings,
unsupported kinds and RBAC failures retain their causes and fail without
unlimited retries.

One owned worker merges a kube-runtime watcher per resolved target.
Watchers perform list-then-watch using Kubernetes resource versions.
On an interrupted watch the shared reconnect policy reopens a client and
relists; on `410 Gone`, a fresh list reconciles creations, updates and
deletions that happened while unobserved. Reopening all watches after an
identity refresh prevents another target retaining an expired credential.
No numeric or cross-resource comparison of resource versions is made.

The worker keeps an in-memory UID-to-version/owner image. It records an
object only when its graph-change envelope enters the bounded output
channel. A list completion deletes previously emitted objects absent from
that target. The mapper shared with the snapshot provider produces stable
UID-based nodes, typed properties and optional owner relations.

Pause acknowledges at a work boundary and gates reads, reconnects and
commits until Resume. Stop cancels waits, closes the pause gate and joins
the owned worker. Drain commits already-read work only while the output
has capacity; the next activation reconciles any remaining work. One
object's queued changes are atomic with its emitted-image update.

The same commit updates a full-record current view through the SDK's shared
record-operation helper. Its `SnapshotProvider` waits for every initial
list, including removal reconciliation, then clones the view and its
producer/sequence cursor under the commit lock. The graph binds live pipes
before reading the snapshot and discards buffered changes through that
cursor. This initializes both whole-graph and late subscriptions without a
separate list/watch race. Stop and worker failure invalidate the reader and
wake pending reads. Readiness is about the committed observed view, not a
transactional or linearizable snapshot of all Kubernetes resources.

Within the same component object, Stop/Start preserves the image, queued
output and sequence. A recreated object begins above the graph-provided
output sequence floor and uses its graph-assigned producer incarnation.
A processing failure is reported once through `next`; Stop does not report
the same error again. Disposal erases no upstream state because this is a
read-only source.

## Deliberate limits

The graph's bootstrap live-suffix window is bounded before a cut is
installed (default 1024 envelopes / 16 MiB). A large initial list can
overflow it before the source-owned full view is ready. The graph then
fails the subscriber's start as retryable; the next start clears what was
held and captures a new snapshot and cut within the same bounds, so no
partial view is exposed. The source needs no rebind operation of its own.
A volatile model reloads only with `recovery: autoReset`, which is safe
because this source's current view rebuilds it. The example's 4097-object
test qualifies convergence through reconciliation. Raising a bound,
suppressing initial events or buffering an unbounded plugin outbox is not
part of this design.

The image and queue do not survive a process restart or component
recreation. Output identity is volatile, and no durable replay or
restartable-output claim is made. New and returning volatile subscribers
can rebuild current state from the source-owned snapshot, but changes that
occurred while unobserved cannot be replayed as history. Persistent
subscribers requiring restartable input are not supported.

The standalone Kubernetes snapshot provider maps identical objects, but
its paginated reads across kinds/namespaces are not a transaction and
establish no source handover position. It is exact only while the selected
data is quiescent. No coordinated provider is exported: correct concurrent
snapshot/tail pairing for that external provider remains unqualified. The
source-owned current view uses the ordinary output snapshot protocol
instead and never compares Kubernetes resource versions as output cursors.

Source and snapshot must use the same selection, mapping, cluster and
default namespace. Their pure element-identity declaration binds all
nonsecret selection/connection settings; it cannot detect kubeconfig file
contents, secret rotation, or environment-dependent cluster changes.
