# Logs, positions and slow consumers

Research notes, 2026-12-22. Topic: systems where a producer writes once and each consumer reads at its own pace. For each system: does the producer learn about, wait for, or get refused because of a slow consumer, and what does a consumer that fell too far behind experience.

Marks: [opened] = I read the primary page. [search only] = I saw only a search result. [not opened] = general knowledge, not checked in this session.

For each system:
- (a) Does the producer know its consumers?
- (b) What bounds the stored data?
- (c) The choices when the bound is reached, and the default.
- (d) How a consumer that lost data finds out, and how it recovers.

---

## 1. Apache Kafka

Sources:
- https://kafka.apache.org/intro
- https://kafka.apache.org/42/configuration/topic-configs/
- https://kafka.apache.org/42/configuration/consumer-configs/

(a) No. The producer writes to a topic partition. Reading does not delete events. Events stay after they are read [opened, intro]. Consumers keep their own offsets [not opened].

(b) Time and size only. `retention.ms` defaults to 7 days. `retention.bytes` defaults to -1 (no size limit). It applies per partition [opened, topic-configs]. `cleanup.policy` defaults to `delete`, which drops old segments when the time or size limit is reached [opened, topic-configs]. Consumers do not hold data back [opened, intro: retention is a per-topic time setting]. Kafka says its performance is "effectively constant with respect to data size" [opened, intro].

(c) There is one choice: drop the oldest segments. The producer is never held or refused because of a consumer. (Producers can be throttled by quotas or a full broker disk. That is not about consumers.) [not opened]

(d) The consumer finds out when it asks for an offset that no longer exists. `auto.offset.reset` decides what happens. Values: `earliest`, `latest` (default), `by_duration:<d>`, `none` (throw an exception to the consumer) [opened, consumer-configs]. The exception in the Java client is `OffsetOutOfRangeException` [not opened]. With `earliest` or `latest` the reset is silent, so the consumer skips data without an error. With `none` the application gets the error and must decide how to resync. Kafka has no built-in way to make the consumer whole again. A compacted topic (`cleanup.policy=compact`) keeps the last value for each key, so a consumer can rebuild state by reading it from the start [not opened].

## 2. Apache Pulsar

Sources:
- https://pulsar.apache.org/docs/next/cookbooks-retention-expiry/
- https://raw.githubusercontent.com/apache/pulsar/master/conf/broker.conf
- https://pulsar.apache.org/docs/next/concepts-messaging/

(a) The producer does not address subscriptions. But the broker keeps one cursor for each subscription, and unacknowledged messages stay for the slowest subscription [opened, concepts-messaging]. So the broker knows the consumers, and the backlog quota can push back on the producer.

(b) The backlog quota is a size or time limit on the unacknowledged backlog [opened, cookbook]. Retention (for acknowledged messages) defaults to 0. TTL marks old unacknowledged messages as acknowledged. By default unacknowledged messages are kept forever [opened, cookbook]. Broker defaults: `backlogQuotaDefaultLimitBytes=-1` and `backlogQuotaDefaultLimitSecond=-1`, that is no limit [opened, broker.conf].

(c) Three policies [opened, cookbook and broker.conf]:
- `producer_request_hold`: the producer's send is held until there is room, up to the client's send timeout. This is the default in broker.conf.
- `producer_exception`: the producer gets an exception when it sends.
- `consumer_backlog_eviction`: the broker drops the oldest messages from the slowest subscription's backlog. broker.conf: "evicts the oldest message from the slowest consumer's backlog".
So by default, if a quota is set, one slow subscription holds the producer for all.

(d) Under eviction or TTL the subscription's cursor is moved forward [opened, cookbook, for TTL]. The docs I opened do not say what the consumer sees. I could not confirm that it gets any signal. It appears to be silent. A Reader (non-durable cursor) is not moved by TTL; it needs retention to keep its data [opened, cookbook]. Recovery is up to the application.

## 3. NATS

Sources:
- https://docs.nats.io/nats-concepts/core-nats/pubsub
- https://docs.nats.io/running-a-nats-service/nats_admin/slow_consumers
- https://docs.nats.io/nats-concepts/jetstream/streams
- https://docs.nats.io/nats-concepts/jetstream/consumers

### Core NATS

(a) No. The server does not store messages for later. A subscriber that is not connected never gets them [opened, pubsub].

(b) Per-connection buffers and a write deadline on the server. Client libraries have a pending limit for each subscription. Go defaults to 500,000 messages and 64 MB [opened, slow_consumers].

(c) If the server cannot write to a client within the deadline, it closes that client's connection. The publisher keeps going [opened, slow_consumers]. Inside the client, messages over the pending limit are dropped.

(d) The client sees a disconnect, or an async slow-consumer error (`ErrSlowConsumer` in Go). `Dropped()` counts lost messages [opened, slow_consumers]. Recovery is up to the application. Core NATS has no replay.

### JetStream

(a) The stream does not depend on consumers under the default Limits retention. Under Interest or WorkQueue retention, messages are removed once consumers have them [opened, streams].

(b) `MaxMsgs`, `MaxBytes`, `MaxAge`. All unlimited by default [opened, streams].

(c) Discard policy: Old (default) deletes the oldest messages. New turns away new messages when the stream is full [opened, streams]. I could not confirm the exact error the publisher gets with Discard New. `MaxAckPending` (default 1000) limits unacknowledged messages for one consumer. When it is reached, the server stops delivering to that consumer only [opened, consumers]. That holds the slow consumer, not the producer.

(d) The pages I opened do not describe what a consumer sees when its next message was removed. I believe it skips to the first message that remains [not opened]. Not confirmed.

## 4. RabbitMQ (fanout exchange, one queue per consumer)

Source: https://www.rabbitmq.com/docs/maxlength

(a) The publisher sends to an exchange. It does not name consumers. With one queue for each consumer, each queue fills at its own consumer's pace [not opened for the fanout pattern].

(b) `x-max-length` (messages) and `x-max-length-bytes` (body bytes) for each queue [opened]. Unbounded unless set [not opened].

(c) `x-overflow` [opened]:
- `drop-head` (default): drop or dead-letter the oldest messages.
- `reject-publish`: discard the newest message.
- `reject-publish-dlx`: as `reject-publish`, and also dead-letter it.

(d) With `drop-head` the consumer is not told, unless a dead-letter exchange is set up and someone reads it. With `reject-publish` and publisher confirms on, the publisher gets a `basic.nack`. If the message went to several queues and only one is full, the publisher still gets a nack, but the other queues get the message [opened]. So with `reject-publish`, one slow consumer's queue makes the publisher see failures for a message that the others received. The publisher cannot tell which queue refused. The doc says the publisher "will be informed of the reject via a basic.nack" [opened].

## 5. DDS (also ROS 2)

Sources:
- https://fast-dds.docs.eprosima.com/en/latest/fastdds/dds_layer/core/policy/standardQosPolicies.html
- https://community.rti.com/static/documentation/connext-dds/current/doc/manuals/connext_dds_professional/users_manual/users_manual/HISTORY_QosPolicy.htm
- OMG DDS 1.4 spec, https://www.omg.org/spec/DDS/1.4/PDF (returned 403; not read)
- ROS 2 QoS page (blocked by bot protection; not read)

(a) Yes. A RELIABLE writer tracks acknowledgements from each matched reader [opened, Fast DDS].

(b) The writer's HISTORY and RESOURCE_LIMITS. KEEP_LAST (default, depth 1 in Fast DDS) keeps the newest `depth` samples. KEEP_ALL keeps samples until all readers have them, limited only by resource limits [opened, Fast DDS]. Writer and reader each set their own HISTORY. RTI: "There is no requirement that the publishing and subscribing sides use compatible values" [opened, RTI].

(c)
- RELIABLE + KEEP_ALL: when the writer's history is full, `write()` blocks up to `max_blocking_time` waiting for all readers to acknowledge the oldest sample, then returns a timeout error [opened, Fast DDS]. Fast DDS default `max_blocking_time` is 100 ms [opened, Fast DDS]. So the slowest reader holds the writer, then the writer is refused.
- RELIABLE + KEEP_LAST: a sample is kept until all readers acknowledge it or it is replaced [opened, RTI]. So the writer overwrites the oldest, and a slow reader loses it. RTI does not state the loss outright; that is my inference from the text.
- BEST_EFFORT: no retransmission; lost samples stay lost [opened, Fast DDS].

(d) A reader can learn of losses through status callbacks such as SAMPLE_LOST [not opened]. Recovery: DURABILITY (TRANSIENT_LOCAL) lets a late reader get the writer's kept history [not opened]. With KEEP_LAST the reader converges to the latest value per instance, which suits state data.

## 6. Redis Streams

Sources:
- https://redis.io/docs/latest/commands/xtrim/
- https://redis.io/docs/latest/commands/xautoclaim/
- https://redis.io/docs/latest/develop/data-types/streams/ (page too long; consumer group sections not reached)

(a) The producer (`XADD`) does not know the groups. Each consumer group keeps its own last-delivered ID and a pending entries list (PEL) [not opened; that section was past what I read].

(b) Trimming by `MAXLEN` (count) or `MINID` (ID), on `XADD` or `XTRIM`. Without trimming the stream grows without limit [opened, xtrim].

(c) Trimming always drops the oldest entries. From Redis 8.2 there are three options for groups [opened, xtrim]:
- `KEEPREF` (default): trim regardless of groups, keep PEL references.
- `DELREF`: trim and remove the references from all PELs.
- `ACKED`: only remove entries that all groups have read and acknowledged. But if that would leave more than `MAXLEN`, trimming still stops at the limit.
So by default a slow group never holds the producer; it loses entries.

(d) A group that never read the trimmed entries simply never sees them. Its next read gives the oldest entry that remains [not opened]. For entries that were delivered but not acknowledged, `XAUTOCLAIM` (since Redis 7.0) returns the IDs of messages that no longer exist and removes them from the PEL [opened, xautoclaim]. Recovery is up to the application.

## 7. LMAX Disruptor

Sources:
- https://lmax-exchange.github.io/disruptor/user-guide/index.html
- https://github.com/LMAX-Exchange/disruptor/blob/master/src/main/java/com/lmax/disruptor/RingBuffer.java

(a) Yes. Consumers register their sequences as gating sequences [opened, user guide].

(b) The ring size and the slowest consumer. No consumer sequence may be lower than the producer's sequence minus the ring size [opened, user guide]. Only the leaf consumers of the dependency graph need to be checked [opened, user guide].

(c) Hold the producer. `next()` waits for space [opened, RingBuffer.java: implied by contrast with `tryNext()`]. `tryNext()` does not block; it throws `InsufficientCapacityException` [opened, RingBuffer.java]. There is no drop option. So the slowest consumer holds the producer and so holds all other consumers too.

(d) Consumers never lose data. They only slow everyone.

## 8. Aeron

Sources:
- https://github.com/aeron-io/aeron/blob/master/aeron-client/src/main/java/io/aeron/Publication.java
- https://github.com/aeron-io/aeron/blob/master/aeron-driver/src/main/java/io/aeron/driver/MaxMulticastFlowControl.java
- https://github.com/aeron-io/aeron/blob/master/aeron-driver/src/main/java/io/aeron/driver/MinMulticastFlowControl.java
- https://github.com/aeron-io/aeron/blob/master/aeron-driver/src/main/java/io/aeron/driver/AbstractMinMulticastFlowControl.java
- https://github.com/aeron-io/aeron/blob/master/aeron-driver/src/main/java/io/aeron/driver/TaggedMulticastFlowControl.java
- https://github.com/aeron-io/aeron/wiki/Multiple-Destinations
(The wiki flow control page did not load; I used the source.)

(a) Depends on the strategy. Receivers send status messages with their position.

(b) The term buffers of the publication (a fixed window) and the flow control strategy.

(c) Flow control strategies for multicast [opened, source]:
- max: the source calls it "Default multicast sender flow control strategy." Max of right edges; no tracking of receivers. The fastest receiver sets the pace. Slow receivers fall behind and lose data.
- min: tracks the minimum of all receivers. The slowest holds the publisher. A receiver whose status messages stop is timed out and removed from the minimum. A `groupMinSize` can be set; below it, receivers do not limit the sender.
- tagged: minimum only over receivers with a matching tag. Untagged receivers do not hold the sender [opened, implied by "only for tagged members"].
`offer()` returns `BACK_PRESSURED` when subscribers prevent more sending, `NOT_CONNECTED`, `ADMIN_ACTION`, `CLOSED`, or `MAX_POSITION_EXCEEDED` [opened, Publication.java]. `offer` never blocks; the caller decides whether to retry.

(d) A receiver that falls outside the window loses data. I believe it sees the image go unavailable and must rejoin [not opened]. Aeron Archive lets a subscriber replay a recorded stream to catch up [not opened].

## 9. ZeroMQ PUB/SUB

Sources:
- https://libzmq.readthedocs.io/en/latest/zmq_socket.html
- https://zguide.zeromq.org/docs/chapter5/

(a) The PUB socket keeps a queue for each subscriber, but the application cannot see subscribers [opened, guide].

(b) The high-water mark (HWM), per subscriber [opened, zmq_socket: wording says the mute state is reached "for a subscriber"].

(c) Drop. When one subscriber's HWM is reached, messages for that subscriber are dropped until it drains. `zmq_send()` never blocks on PUB [opened, zmq_socket]. Other subscribers and the publisher are not affected.

(d) The subscriber is not told. The guide lists the options: queue at publisher, queue at subscriber, drop at HWM, disconnect the slow subscriber (ZeroMQ does not do this), or the Suicidal Snail [opened, guide]. Suicidal Snail: the subscriber checks a publisher timestamp (or sequence number) on each message. If it is too far behind, it alerts and exits [opened, guide]. The guide's words: "let's convince the subscriber to kill itself" [opened, guide]. Recovery then is a restart plus a state snapshot (the guide's Clone pattern, chapter 5) [not opened].

## 10. Chronicle Queue

Source: https://github.com/OpenHFT/Chronicle-Queue (README). The vendor docs at portal.chronicle.software need a login; not read.

(a) No. Every tailer sees every message, and a tailer can join at any time. Reading does not remove messages [opened, README].

(b) Disk. Files roll by a fixed roll cycle. By default files are kept forever. A `StoreFileListener` tells you when a file is no longer used, so you can delete or archive it [opened, README].

(c) The README calls it producer-centric and says it never pushes back on the producer [opened, README]. The only bound is disk, which the operator manages.

(d) Named tailers store their position and resume after restart [opened, README]. I could not confirm what a tailer sees when its file was deleted.

## 11. Change data capture: Debezium and Kafka

Sources:
- https://debezium.io/documentation/reference/stable/architecture.html
- https://debezium.io/documentation/reference/stable/connectors/postgresql.html

(a) No. The connector writes change events to a Kafka topic per table [opened, architecture]. Consumers read Kafka as in section 1. The architecture page does not say this in words; it follows from Kafka [not opened as a statement].

(b) On the Kafka side, Kafka retention. On the database side, the replication slot keeps all WAL the connector still needs, even during outages [opened, postgresql]. So a slow or stopped connector grows the database's WAL. This is the one place where the reader holds the writer's storage.

(c) Kafka: drop oldest (section 1). Database: WAL grows. PostgreSQL can cap the slot (`max_slot_wal_keep_size`), which ends replication when exceeded [opened, Materialize postgres page, see 12].

(d) Lost slot: the connector can skip events, which "can lead to silent data loss" [opened, postgresql]. The fix is to re-snapshot (`snapshot.mode=initial`) [opened, postgresql].
Incremental snapshot: send an `execute-snapshot` signal (signal table or Kafka signal topic). The connector reads the named tables in chunks by primary key (default 1024 rows), interleaved with streaming. Within a chunk window, a streamed change for the same key wins over the snapshot read. Snapshot rows go out as `op: "r"` events on the same topics. `additional-conditions` can filter rows. It resumes after interruption [opened, postgresql]. This is how a consumer that lost data can be made whole without stopping the stream.

## 12. Stream processors with no back pressure to the source

Sources:
- https://timelydataflow.github.io/timely-dataflow/chapter_4/chapter_4_3.html
- https://materialize.com/docs/ingest-data/
- https://materialize.com/docs/ingest-data/postgres/
- Faucet paper slides, https://strymon-system.github.io/assets/pdf/slides/beyondmr-faucet.pdf [search only]

Timely Dataflow: "Timely dataflow doesn't have a built in notion of flow control" [opened]. The reasons given: some users want it and some do not, and it is hard to get right. The guide shows flow control built by the application with a feedback edge and frontiers [opened]. Faucet later added modular flow control on top of Timely [search only].

Materialize: it does not push back on the upstream database. It reads continuously. If it falls behind, queries under strict serializable may block until it catches up [opened, ingest-data]. Lag is a thing you monitor. On PostgreSQL the replication slot keeps WAL that Materialize has not consumed, and it cannot be reclaimed while the source is down [opened, postgres]. With `max_slot_wal_keep_size`, PostgreSQL invalidates the slot when the cap is passed. Then the source fails and must be dropped and re-created; the new source snapshots the current state; missed changes come in through the snapshot, not replay [opened, postgres]. So: no back pressure, the upstream log absorbs the lag, and the recovery path is a fresh snapshot.

---

## Which pattern never lets one slow consumer affect the producer or the others?

The pattern: **one shared log, bounded only by size or time, with a position held by each consumer.** The producer appends and is never told about consumers. When the bound is reached the oldest entries go. A consumer that falls behind the oldest entry is the only one affected.

Systems that work this way by default: Kafka (delete policy), NATS JetStream (Limits retention, Discard Old), Redis Streams (trim with `KEEPREF` or `DELREF`), Chronicle Queue, Pulsar with `consumer_backlog_eviction` (but this is not its default). Close variants that drop per consumer instead of using a shared log: ZeroMQ PUB (per-subscriber HWM, drop), core NATS (cut off the slow connection), Aeron with max or tagged flow control, RabbitMQ with one `drop-head` queue per consumer.

Systems where the slowest consumer holds or refuses the producer: LMAX Disruptor (always), DDS RELIABLE + KEEP_ALL, Aeron min, Pulsar `producer_request_hold` (its default) and `producer_exception`, RabbitMQ `reject-publish` (one full queue nacks the publisher), JetStream Discard New or Interest/WorkQueue retention, Postgres replication slots (WAL grows).

What the pattern costs:
1. **A slow consumer loses data.** It must detect the gap and be made whole. Detection ranges from silent (Kafka with `earliest`/`latest`, RabbitMQ `drop-head`, ZeroMQ, Pulsar eviction) to explicit (Kafka with `none`, NATS slow-consumer error, Redis deleted IDs).
2. **A resync path is required.** Every system that drops data relies on something outside the log to recover: a snapshot (Debezium incremental snapshot, Materialize re-create, ZeroMQ Clone pattern), a compacted topic, or reading from the start. Without it, loss is permanent.
3. **Storage is sized by time window, not by need.** The operator picks how far behind any consumer may fall. Too small and consumers lose data often. Too large and disk is used for data that all consumers may already have.
4. **No end-to-end flow control.** The producer gets no signal that the system is overloaded. Overload shows up only as consumer lag, which someone must monitor (Materialize, Kafka lag).
5. **Gap detection needs positions.** Each entry needs a sequence number or offset, and each consumer must know its own position, so it can tell "I missed something" from "nothing new".

## What I could not confirm

- What a Pulsar consumer sees when its backlog is evicted.
- The exact error a JetStream publisher gets with Discard New, and what a JetStream consumer sees when its next message was removed.
- The DDS spec text (403) and the ROS 2 QoS page (blocked). DDS claims rest on Fast DDS and RTI docs.
- That RTI KEEP_LAST loss of unacknowledged samples is stated outright; it is inferred.
- What a Chronicle tailer sees when its file was deleted (vendor docs need a login).
- Redis consumer group internals (that part of the long page was not reached).
- Aeron default receiver timeout and what an Aeron receiver sees when it falls out of the window.

## Summary table

| System | (a) Producer knows consumers | (b) Bound | (c) At the bound (default first) | Slow consumer can affect producer? | (d) Consumer finds out / recovers |
|---|---|---|---|---|---|
| Kafka | No | Time (7 d) and size (none) | Drop oldest only | No | `auto.offset.reset`: silent jump (default `latest`) or exception (`none`); resync by app or compacted topic |
| Pulsar | Broker tracks cursors | Backlog quota (none by default), TTL, retention | Hold producer (default); exception to producer; evict slowest backlog | Yes by default | Eviction: not confirmed, appears silent |
| NATS core | No | Write deadline, client pending limit | Cut off slow connection; client drops | No | Disconnect or slow-consumer error, `Dropped()` count; no replay |
| NATS JetStream | No (Limits) | Msgs, bytes, age (unlimited by default) | Discard Old (default); Discard New refuses publisher | No with Discard Old | Not confirmed |
| RabbitMQ, queue per consumer | No | Per-queue length or bytes | Drop head (default); reject publish (nack) | Yes with reject-publish | Drop head: silent unless dead-lettered |
| DDS | Yes (reliable acks) | Writer history depth or resource limits | KEEP_LAST: overwrite oldest; KEEP_ALL: block `max_blocking_time` then timeout | Yes with KEEP_ALL | Sample-lost status (not opened); durability for late joiners |
| Redis Streams | No | MAXLEN or MINID trim | Trim oldest, KEEPREF (default), DELREF, ACKED | No (ACKED still capped) | Next read starts at oldest left; XAUTOCLAIM returns deleted IDs |
| LMAX Disruptor | Yes (gating sequences) | Ring size, slowest consumer | Hold producer; `tryNext` throws | Yes, always | Never loses data |
| Aeron | Via status messages | Term buffers | max (default): fastest sets pace; min: slowest holds; tagged: tagged group holds; `offer` returns BACK_PRESSURED | Yes with min or tagged | Falls out of window; Archive replay (not opened) |
| ZeroMQ PUB/SUB | Not visible to app | Per-subscriber HWM | Drop for that subscriber | No | Silent; Suicidal Snail exits; resync by snapshot |
| Chronicle Queue | No | Disk; files kept forever by default | Never pushes back on producer; operator deletes old files | No | Named tailers resume; deleted-file case not confirmed |
| Debezium + Kafka | No | Kafka retention; DB WAL held by slot | Kafka drops oldest; WAL grows, slot cap ends replication | Upstream DB disk, yes | Incremental snapshot or full re-snapshot |
| Timely / Materialize | No back pressure | Upstream log (WAL, Kafka) | Lag grows; slot invalidated past cap | Upstream DB disk, yes | Monitor lag; re-create source, fresh snapshot |
