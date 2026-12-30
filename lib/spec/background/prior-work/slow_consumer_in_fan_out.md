# A slow consumer in a fan-out

Question: one producer feeds several consumers. One consumer becomes slow or stops. What happens to the producer and to the other consumers?

Research date: 2026-12-22.

Marks:

- [opened]: I read the primary page or source file.
- [search only]: I saw only a search result or a secondary page.
- [not opened]: general knowledge. I did not confirm it.

Groups used below:

- A. Block everyone.
- B. A buffer for each consumer, then drop for that consumer only.
- C. Refuse and tell the producer.
- D. A shared log with a position for each consumer.

## 1. Vector

Sources:

- https://vector.dev/docs/architecture/buffering-model/ [opened]
- https://raw.githubusercontent.com/vectordotdev/vector/master/lib/vector-core/src/fanout.rs [opened]

Findings:

- Each sink has its own buffer. The default is in memory, 500 events. [opened, buffering-model]
- `when_full` has three values: `block` (the default), `drop_newest`, and `overflow` (memory to disk; the page says it is not ready for production). [opened, buffering-model]
- With `block`, back pressure goes from the sink, through transforms, to the source. [opened, buffering-model]
- The fan-out code sends each batch to all sinks. A send completes only when every sink has accepted the batch. So one full sink stops the send for all sinks. [opened, fanout.rs]
- Comment in fanout.rs: "subsequent sends cannot proceed until all paused sinks have been replaced". [opened, fanout.rs]
- With `drop_newest`, the full sink's buffer drops the new event. The fan-out send to that sink then completes at once. So the other sinks and the source continue. This is my reading of the two sources together. [opened, inferred]

Answers:

- (a) Producer: with the default, it is blocked. With `drop_newest`, it continues.
- (b) Other consumers: with the default, they stop getting new events when their own buffers drain. With `drop_newest`, they are not affected.
- (c) Slow consumer's data: with the default, kept (nothing is lost; the source is held). With `drop_newest`, new events are dropped for that sink only.
- (d) A setting for each sink. Default `block`.
- Group: A by default; B with `drop_newest`.

## 2. OpenTelemetry Collector

Sources:

- https://github.com/open-telemetry/opentelemetry-collector/blob/main/internal/fanoutconsumer/traces.go [opened]
- https://github.com/open-telemetry/opentelemetry-collector/blob/main/exporter/exporterhelper/README.md [opened]
- https://github.com/open-telemetry/opentelemetry-collector/blob/main/exporter/exporterhelper/internal/queue/queue.go [opened, via the GitHub API]
- https://opentelemetry.io/docs/collector/architecture/ [opened]
- https://opentelemetry.io/docs/collector/resiliency/ [opened]
- https://github.com/open-telemetry/opentelemetry-collector/issues/6961 [opened]
- https://github.com/open-telemetry/opentelemetry-collector/pull/7868 [opened]
- https://github.com/open-telemetry/opentelemetry-collector/pull/7486 [opened]

Findings:

- The fan-out consumer calls each next consumer in turn, in one loop, on the caller's goroutine. An error from one does not stop the others. All errors are joined into one error and returned to the caller. [opened, traces.go]
- The path from receiver to fan-out to processors is a synchronous function call. If one consumer blocks, the receiver stops too. [opened, architecture]
- Each exporter has its own `sending_queue`. Defaults: enabled, size 1000, `block_on_overflow` false. [opened, exporterhelper README]
- With `block_on_overflow` false, a full queue rejects the data at once. With true, the call waits for space. [opened, exporterhelper README]
- The rejection is an error: `ErrQueueIsFull`, text "sending queue is full". [opened, queue.go]
- The resiliency page says data is dropped when the queue is full. It does not say what the client gets. [opened, resiliency]
- Because the fan-out returns the joined error, the receiver sees an error even when the other exporters accepted the data. This follows from traces.go. [opened, inferred]
- Issue 6961 states the duplicate problem: the caller cannot tell which branch failed, and can only retry the whole fan-out, which duplicates data on the branches that succeeded. The issue was closed "not planned" in March 2025. [opened]
- PR 7868 proposed to mark a partly failed fan-out error as permanent, so that nobody retries it. It was closed without merge. [opened]
- PR 7486 is about passing exporter errors back to the receiver so the client gets a correct status code. It was closed. I did not check what replaced it. [opened]
- A vendor post reports duplicates on retry in the `load_balancing` exporter. [search only: https://oneuptime.com/blog/post/2026-12-03-detect-duplicate-logs-load-balancing-exporter/view]

Answers:

- (a) Producer (receiver): by default it gets an error back at once. With `block_on_overflow` true, it is blocked.
- (b) Other consumers: by default, they get the data. If the client retries because of the error, they get it again (duplicates). With blocking, they wait too.
- (c) Slow consumer's data: by default, refused for that exporter only (dropped unless the client retries). With blocking, kept.
- (d) A setting for each exporter. Default: refuse.
- Group: C by default (refuse and tell the producer), with a documented duplicate problem; A with `block_on_overflow`. It also has a buffer for each consumer, so it overlaps B.

## 3. Apache NiFi

Sources:

- https://nifi.apache.org/docs/nifi-docs/html/user-guide.html [opened]
- https://www.mail-archive.com/users@nifi.apache.org/msg04621.html [search only]
- https://community.cloudera.com/t5/Support-Questions/Understanding-Apache-NiFi-Back-Pressure-Mechanics-Soft/m-p/198955 [search only]

Findings:

- Each connection is a queue with two thresholds: object count and data size. Defaults for new connections: 10,000 objects and 1 GB. Set 0 to turn it off. [opened, user guide]
- When a queue reaches a threshold, the processor at the source of that connection is no longer scheduled to run. [opened, user guide]
- The user guide does not say what happens when only one of several outgoing connections is full. [opened, user guide]
- A NiFi contributor on the mailing list says the processor is not scheduled if any outgoing connection is full. The exception is the `@TriggerWhenAnyDestinationAvailable` annotation, used by DistributeLoad. [search only]
- The thresholds are soft. A queue can go past them. [search only]
- Data is never dropped by back pressure. It waits in the queue or upstream. [opened, user guide; inferred from "no longer scheduled"]

Answers:

- (a) Producer: not scheduled until the full queue drops below the threshold.
- (b) Other consumers: they stop getting new data after their queues drain.
- (c) Slow consumer's data: kept.
- (d) Thresholds are settings for each connection. Defaults 10,000 objects, 1 GB. The "any connection full" rule is not a setting.
- Group: A.

## 4. Fluent Bit

Sources:

- https://docs.fluentbit.io/manual/administration/buffering-and-storage [opened]
- https://docs.fluentbit.io/manual/administration/backpressure [opened]

Findings:

- `mem_buf_limit` is set for each input. Default 0 (no limit). With memory buffering, the input is paused when the limit is reached. [opened]
- With the `memrb` buffer type, the oldest chunks are dropped instead of pausing. [opened, buffering-and-storage]
- With filesystem storage, each output has its own queue. `storage.total_limit_size` for each output caps it. Default: no limit. At the cap, the oldest chunk in that output's queue is discarded. [opened]
- Quote: "the oldest chunk from its queue will be discarded". [opened, backpressure]
- `storage.pause_on_chunks_overlimit` (for each input, default off) decides whether the input pauses when the global `storage.max_chunks_up` is reached. [opened]
- The pages do not say whether a slow output pauses the input for all outputs under memory buffering. A chunk routed to several outputs stays in memory until all have flushed it, so it probably counts against the input's limit. I could not confirm this. [opened; not confirmed]

Answers:

- (a) Producer (input): memory buffering, paused at `mem_buf_limit`. Filesystem with a size limit: continues.
- (b) Other consumers: filesystem with a limit: not affected. Memory buffering: probably paused with the input (not confirmed).
- (c) Slow consumer's data: filesystem with a limit: oldest dropped for that output only. Memory: kept, input paused.
- (d) Settings. Defaults: memory storage, no limit (so neither pause nor drop until memory runs out).
- Group: B with filesystem storage and `storage.total_limit_size`; A (pause input) with `mem_buf_limit`.

## 5. Logstash

Source:

- https://www.elastic.co/guide/en/logstash/current/pipeline-to-pipeline.html [opened]

Findings:

- By default, one blocked output blocks the pipeline, so all outputs stop. This keeps at-least-once delivery. Quote: Logstash "is blocked when any single output is down". [opened]
- The output isolator pattern: an intake pipeline sends to one downstream pipeline for each output. Each downstream pipeline has a persistent queue. Then one output can be down while the others continue. [opened]
- Cost: up to twice the disk and about three times the serialization work. [opened]
- If any downstream persistent queue becomes full, both outputs stop again. [opened]

Answers:

- (a) Producer: blocked (default). With the pattern, blocked only after the slow output's queue is full.
- (b) Other consumers: stop (default). With the pattern, continue until the slow queue is full.
- (c) Slow consumer's data: kept.
- (d) Not a setting. The pattern is a pipeline layout the user builds.
- Group: A. The isolator pattern adds a buffer for each consumer, but when that buffer is full it blocks everyone; it never drops.

## 6. Telegraf

Sources:

- https://raw.githubusercontent.com/influxdata/telegraf/master/docs/CONFIGURATION.md [opened]
- https://raw.githubusercontent.com/influxdata/telegraf/master/cmd/telegraf/agent.conf [opened]

Findings:

- `metric_buffer_limit` is the maximum number of unwritten metrics for each output. Default 10000. Each output can override it. [opened]
- When the memory buffer is full, the oldest metrics are overwritten by new ones. With `buffer_strategy_keep = oldest`, new metrics are dropped instead. That option does not apply to the disk buffer. [opened, CONFIGURATION.md]
- `metric_batch_size` default 1000. [opened, agent.conf]
- The page does not say whether a slow output affects the inputs or the other outputs. Separate buffers for each output suggest it does not. Not confirmed. [opened; not confirmed]

Answers:

- (a) Producer: not blocked (inferred).
- (b) Other consumers: not affected (inferred).
- (c) Slow consumer's data: oldest dropped for that output only.
- (d) A setting for each output. Default 10000, drop oldest.
- Group: B.

## 7. Akka Streams (Pekko Streams has the same API)

Sources:

- https://doc.akka.io/libraries/akka-core/current/stream/operators/Broadcast.html [opened]
- https://doc.akka.io/libraries/akka-core/current/stream/stream-dynamic.html [opened]
- https://doc.akka.io/libraries/akka-core/current/stream/stream-rate.html [opened]

Findings:

- `Broadcast` emits only when all outputs have demand. It back-pressures when any output back-pressures. [opened, Broadcast]
- `BroadcastHub`: the producer goes at the rate of the slowest consumer. Quote: "adapted to the slowest consumer". [opened, stream-dynamic]
- `buffer(size, OverflowStrategy)` can be put on a branch. Strategies: backpressure, dropHead, dropTail, dropNew, dropBuffer, fail. [opened, stream-rate]
- There is no default overflow buffer on a branch. Each async operator has a small internal buffer (default 16) for speed only. [opened, stream-rate]
- With a `buffer` and a drop strategy on one branch, that branch drops and the others continue. This is a standard use, but the page does not show it for a slow branch. [opened; inferred]
- `fail` ends the stream with an error when the buffer is full. [opened, stream-rate]

Answers:

- (a) Producer: slowed to the slowest branch (default).
- (b) Other consumers: slowed too (default).
- (c) Slow consumer's data: kept (default). With a drop strategy on that branch: dropped for that branch only. With `fail`: the stream fails.
- (d) Not a setting on Broadcast. The user adds a `buffer` operator. Default: back pressure.
- Group: A by default; B when the user adds a buffer with a drop strategy.

## 8. GStreamer

Sources:

- https://gstreamer.freedesktop.org/documentation/coreelements/tee.html [opened]
- https://gstreamer.freedesktop.org/documentation/coreelements/queue.html [opened]

Findings:

- `tee` pushes each buffer to every source pad. The docs say to put a `queue` in each branch so each runs in its own thread. Without queues, one stalled branch can hold up the others. [opened, tee]
- `queue` defaults: 200 buffers, 10 MB, 1 second. `leaky` default is `no`. [opened, queue]
- A full non-leaky queue blocks the pushing thread. Quote: it "will block the pushing thread until more space becomes available". [opened, queue]
- `leaky=upstream` drops new buffers. `leaky=downstream` drops old buffers. [opened, queue]

Answers:

- (a) Producer: blocked when the slow branch's queue is full (default). With leaky, continues.
- (b) Other consumers: blocked too (the tee thread is blocked). With leaky, not affected.
- (c) Slow consumer's data: kept (default). With leaky: new or old buffers dropped for that branch only.
- (d) A setting on each queue. Default not leaky.
- Group: A by default; B with `leaky`.

## 9. Apache Flink

Sources:

- https://flink.apache.org/2019/06/05/a-deep-dive-into-flinks-network-stack/ [opened]
- https://nightlies.apache.org/flink/flink-docs-stable/docs/deployment/memory/network_mem_tuning/ [opened]

Findings:

- Credit-based flow control: when a receiver has no credit, the sender stops sending on that logical channel only. Other receivers on the same TCP connection are not affected. [opened, deep dive]
- Quote: "There is backpressure on this logical channel only". [opened, deep dive]
- On the sending side, one output buffer pool is shared by all subpartitions. A cap for each subpartition (default 10 buffers) limits skew. [opened, tuning]
- When the sending pool is exhausted, the producer is blocked. [opened, deep dive]
- Neither page says plainly that one slow subpartition stops the whole sending task. It follows from the cap: when the slow subpartition reaches its cap, the task thread waits for a buffer for it and produces nothing for any subpartition. The tuning page says without overdraft buffers the subtask thread "would block on the backpressure". [opened; the whole-task conclusion is inferred, not confirmed]
- Flink never drops records because of back pressure. [not opened]

Answers:

- (a) Producer: blocked once the slow channel's buffers are used.
- (b) Other consumers: they get no new data, because the producing task has stopped (inferred). Credit flow control only protects other tasks that share the network connection.
- (c) Slow consumer's data: kept.
- (d) Not a setting. Buffer counts are settings.
- Group: A. Credit-based flow control isolates channels on a shared connection, not consumers of one producer.

## 10. Apache Kafka (contrast)

Sources:

- https://kafka.apache.org/intro [opened]
- https://kafka.apache.org/40/implementation/distribution/ [opened]

Findings:

- Events stay after they are read. Quote: "events are not deleted after consumption". Retention is set for each topic. [opened, intro]
- A topic can have many consumers. [opened, intro]
- Offsets are stored for each consumer group. Each group commits its own offsets. [opened, distribution]
- So each group reads at its own pace. A slow group does not slow the producer or other groups. [opened; inferred from the above]
- If a slow group falls behind retention, its data is deleted anyway. `auto.offset.reset` decides where it starts again (default `latest`). [not opened]
- The producer can still be blocked or refused if the broker is full or the producer's own buffer is full. That is not caused by a slow consumer. [not opened]

Answers:

- (a) Producer: not affected.
- (b) Other consumers: not affected.
- (c) Slow consumer's data: kept until retention ends, then lost to that group.
- (d) Retention is a setting for each topic (default 7 days [not opened]).
- Group: D.

## What I could not confirm

- Vector: that `drop_newest` fully isolates the other sinks. It follows from the code, but no page says it.
- OpenTelemetry: the exact status code an OTLP client gets when one exporter's queue is full. Whether PR 7486 was replaced by later work.
- NiFi: the "any outgoing connection full" rule is from a mailing list and community answers, not the official guide.
- Fluent Bit: whether a slow output pauses the input for all outputs under memory buffering.
- Telegraf: whether a slow output ever affects inputs or other outputs.
- Flink: that one slow subpartition stops the whole producing task. Inferred from the shared pool and the cap for each subpartition.
- Kafka: `auto.offset.reset` default and retention default were not checked on a page.

## Summary table

| System | Producer | Other consumers | Slow consumer's data | Setting? Default | Group |
|---|---|---|---|---|---|
| Vector | Blocked (default) | Stop (default) | Kept; or newest dropped | Per sink `when_full`; `block` | A; B with `drop_newest` |
| OTel Collector | Gets error `sending queue is full` | Get data; duplicates if client retries | Refused for that exporter | Per exporter `block_on_overflow`; false | C (overlaps B); A if blocking |
| NiFi | Not scheduled | Stop after their queues drain | Kept | Thresholds per connection; 10,000 / 1 GB | A |
| Fluent Bit | Paused (memory) or continues (filesystem limit) | Isolated with filesystem limit | Oldest dropped for that output | Per output `storage.total_limit_size`; no limit | B (filesystem); A (memory) |
| Logstash | Blocked | Stop | Kept | No; isolator pattern by layout | A (isolator delays it) |
| Telegraf | Continues (inferred) | Not affected (inferred) | Oldest dropped for that output | Per output `metric_buffer_limit`; 10000 | B |
| Akka / Pekko Streams | Slowed to slowest | Slowed | Kept; or dropped with a buffer | User adds `buffer`; back pressure | A; B with a buffer |
| GStreamer | Blocked when queue full | Blocked | Kept; or dropped if leaky | Per queue `leaky`; `no` | A; B with `leaky` |
| Flink | Blocked | Stop (inferred) | Kept | No | A |
| Kafka | Not affected | Not affected | Kept until retention | Retention per topic | D |
