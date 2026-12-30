# How a source hands data to the framework: push or pull

Date: 2026-12-22.

Question: when a source component reads from an outside system, does the framework call the source to ask for data (pull), or does the source call the framework to hand data over (push)? And what does the source learn when the framework cannot take the data?

Marks:

- [opened] means I read the primary page at the URL given.
- [search only] means I saw only a search result.
- [not opened] means the claim is from general knowledge. Treat it as unconfirmed.

For each system the notes give:

- (a) who calls whom;
- (b) what the hand-over call does when downstream is full: wait, return an error or code, or drop;
- (c) how the framework pauses or stops the source;
- (d) whether the source knows about its individual consumers.

---

## 1. Kafka Connect: `SourceTask.poll()`

Sources:
- Javadoc: https://kafka.apache.org/39/javadoc/org/apache/kafka/connect/source/SourceTask.html [opened]
- Runtime loop: https://raw.githubusercontent.com/apache/kafka/trunk/connect/runtime/src/main/java/org/apache/kafka/connect/runtime/AbstractWorkerSourceTask.java [opened]

(a) The framework pulls. The worker thread runs a loop and calls `task.poll()`. The task returns a list of records [opened, both URLs]. The Javadoc says to "Poll this source task for new records." If there is no data, `poll()` may wait, but it should return `null` from time to time. This lets the worker move the task to PAUSED [opened, Javadoc].

(b) The source never sees "downstream full". The worker sends the records to the Kafka producer itself. If a send fails with a retriable error, the worker keeps the unsent records. It waits 100 ms and tries again. It does not call `poll()` again until those records are sent [opened, runtime]. In effect, the task is simply not polled. I could not confirm in this code that a full producer buffer appears as a retriable exception. Kafka's own producer can block for up to `max.block.ms` [not opened].

(c) Pause: before each poll the worker checks for a pause and blocks in `awaitUnpause()` [opened, runtime]. Stop: `stop()` is called from another thread. The task must make any outstanding `poll()` return [opened, Javadoc].

(d) No. The task knows only its offsets. `commit()` and `commitRecord()` tell it which records were written to Kafka [opened, Javadoc].

## 2. Apache Flink: `SourceFunction` (old) and FLIP-27 `SourceReader` (new)

Sources:
- `SourceFunction` Javadoc (1.20): https://nightlies.apache.org/flink/flink-docs-release-1.20/api/java/org/apache/flink/streaming/api/functions/source/SourceFunction.html [opened]
- FLIP-27: https://cwiki.apache.org/confluence/display/FLINK/FLIP-27%3A+Refactor+Source+Interface [opened]
- `SourceReader` source: https://raw.githubusercontent.com/apache/flink/master/flink-core/src/main/java/org/apache/flink/api/connector/source/SourceReader.java [opened]

### Old model: `SourceFunction.run(SourceContext)`

(a) The source pushes. Flink calls `run()` once. The source then loops in its own thread and calls `ctx.collect(...)` for each record [opened, Javadoc].

(b) The Javadoc does not say what `collect` does when downstream is full [opened]. From general knowledge, `collect` blocks while the task waits for a free network buffer [not opened]. A source that keeps state must hold the checkpoint lock while it emits and updates state [opened, Javadoc].

(c) `cancel()` sets a flag that the `run` loop checks. On a hard shutdown Flink also interrupts the thread [opened, Javadoc].

(d) No.

The interface is deprecated and will be removed. The Javadoc says to use the new `Source` interface [opened].

### New model: FLIP-27 `SourceReader.pollNext(ReaderOutput)`

(a) The framework pulls. The task's main ("mailbox") thread calls `pollNext`. `pollNext` must not block [opened, FLIP-27 and `SourceReader`]. If it returns `MORE_AVAILABLE`, the runtime calls it again. If it returns anything else, the runtime calls `isAvailable()`. That returns a future, which the reader completes when it has data [opened, `SourceReader`]. In the standard base class, separate fetcher threads may block on the outside system. They hand records to the mailbox thread through a queue [opened, FLIP-27].

(b) The source never sees "downstream full". The mailbox thread simply stops calling `pollNext` while output is back pressured [not opened: the opened pages describe the mailbox loop but do not state this rule].

(c) The runtime stops polling. `pauseOrResumeSplits` lets Flink pause single splits for watermark alignment [opened, `SourceReader`].

(d) No. The reader knows its splits, not its consumers.

### Reasons FLIP-27 gives for the change [opened, FLIP-27]

- Batch and streaming needed separate source code.
- Finding work (splits) and reading data were mixed together. This made sources such as Kafka and Kinesis complex.
- Splits were implicit. This made event-time alignment, per-partition watermarks, dynamic split assignment and work stealing hard to do in a general way.
- The source owned the checkpoint lock. Flink could not optimise around it. The lock was not fair, so the checkpoint thread could starve. It also blocked a lock-free mailbox threading model.
- There were no shared building blocks. Each source wrote its own threading model.

Flink therefore moved from "the source pushes and the call waits" to "the framework pulls". The main reasons were threading, checkpoint consistency and splits, not back pressure as such.

## 3. Debezium embedded engine

Source: https://debezium.io/documentation/reference/stable/development/engine.html [opened]

(a) The engine pushes to the application. The application builds the engine with a handler, either `notifying(Consumer)` or a `ChangeConsumer`, and runs it on an executor. The engine calls `handleBatch(records, committer)`. The handler calls `committer.markProcessed(record)` for each record and then `markBatchFinished()` [opened]. Inside the engine, Debezium connectors are Kafka Connect source tasks that the engine polls [not opened].

(b) The page does not say what happens when the handler is slow [opened]. From general knowledge, the engine calls the handler on its own thread and waits, so a slow handler slows reading [not opened]. With the simple `Consumer` form, the page says the engine logs any exception and goes on to the next record. The failed record is not offered again [opened].

(c) `engine.close()` stops reading, sends the remaining events to the handler and flushes offsets [opened].

(d) There is one handler. Offsets are committed only for records the handler marked as processed [opened].

## 4. Vector: `SourceSender`

Sources:
- https://raw.githubusercontent.com/vectordotdev/vector/master/lib/vector-core/src/source_sender/sender.rs [opened]
- https://raw.githubusercontent.com/vectordotdev/vector/master/lib/vector-core/src/source_sender/output.rs [opened]
- https://raw.githubusercontent.com/vectordotdev/vector/master/lib/vector-core/src/source_sender/errors.rs [opened]

(a) The source pushes. The source runs its own async task and calls `send_event`, `send_event_stream` or `send_batch` on its `SourceSender` [opened, `sender.rs`].

(b) The send waits. The sender awaits a bounded channel, so a full buffer suspends the source until there is space [opened, `output.rs`]. There is an optional send timeout. If it expires, the call returns `SendError::Timeout`, and the unsent events are counted as "timed out" [opened, `output.rs`]. `SendError` has only two variants, `Timeout` and `Closed` [opened, `errors.rs`]. I did not find where the production configuration sets the timeout. In the code I read, only a test constructor passes one.

(c) Shutdown is a separate signal to the source task [not opened]. A closed downstream gives `SendError::Closed` [opened, `errors.rs`].

(d) No. The source can send to named outputs ("ports"), but it does not see the consumers attached to them [opened, `sender.rs`].

## 5. OpenTelemetry Collector: receivers and `Consume*`

Sources:
- https://raw.githubusercontent.com/open-telemetry/opentelemetry-collector/main/receiver/otlpreceiver/internal/trace/otlp.go [opened]
- https://raw.githubusercontent.com/open-telemetry/opentelemetry-collector/main/receiver/otlpreceiver/internal/errors/errors.go [opened]

(a) The receiver pushes. For each incoming request, the OTLP receiver calls `nextConsumer.ConsumeTraces(ctx, td)` [opened, `otlp.go`].

(b) The call returns an error. The receiver turns the error into an answer to its own client [opened, both]:

- If the error already carries a gRPC status, the receiver uses it.
- Otherwise the default is gRPC `Unavailable`, which is retryable. The code comment says "Default to a retryable error."
- If the error is marked permanent (`consumererror.IsPermanent`), the code is `Internal`.
- For HTTP, `Unavailable` and some others become 503 and `ResourceExhausted` becomes 429. Both are retryable. `InvalidArgument` becomes 400. Everything else, including `Internal`, becomes 500.

So the client learns "retry" or "do not retry". A comment in `otlp.go` says permanent errors map to `InvalidArgument`, but the code in `errors.go` gives `Internal`. I report the code. Whether a `Consume*` call can also block (for example inside a queue) depends on the next component, and I did not open those pages.

(c) The receiver itself pushes back by answering the client with retryable codes. The Collector stops receivers through their `Shutdown` method [not opened].

(d) No. The receiver sees one "next consumer". With several pipelines, the Collector puts a fan-out consumer in between [not opened].

## 6. Telegraf: `Accumulator`

Sources:
- https://raw.githubusercontent.com/influxdata/telegraf/master/input.go [opened]
- https://raw.githubusercontent.com/influxdata/telegraf/master/accumulator.go [opened]
- https://raw.githubusercontent.com/influxdata/telegraf/master/agent/accumulator.go [opened]
- https://github.com/influxdata/telegraf/blob/master/docs/INPUTS.md [opened]
- https://github.com/influxdata/telegraf/blob/master/plugins/inputs/amqp_consumer/README.md [opened]

There are two kinds of input.

- Plain input: the agent calls `Gather(acc)` on each interval. This is a framework pull on a timer. Inside `Gather` the plugin pushes metrics with `acc.AddFields(...)` [opened, `input.go`].
- Service input: the agent calls `Start(acc)` once. The plugin keeps the accumulator and pushes at any time until `Stop` returns [opened, `input.go`].

(b) The push waits. `AddFields` ends in a plain channel send with no `select`, so it blocks while the channel is full [opened, `agent/accumulator.go`].

Delivery confirmation: `WithTracking(maxTracked)` gives a tracking accumulator. The plugin adds metric groups and gets a tracking ID. Results come back on the `Delivered()` channel [opened, `accumulator.go`]. The doc comment says "Upgrade to a TrackingAccumulator with space for maxTracked". If the plugin does not read the results and the channel fills, the code panics. This treats overflow as a plugin bug [opened, `agent/accumulator.go`]. Consumer plugins use this with `max_undelivered_messages` to limit how many unwritten messages they read from a broker [opened, amqp_consumer README]. In practice the plugin pulls from its broker only while it has tracking credit.

(c) `Stop()`. After `Stop` returns, the plugin must not write. `Stop` waits for in-flight writes [opened, `input.go`].

(d) No. Delivery results are per metric group, not per output.

## 7. Fluent Bit: input plugins

Sources:
- https://raw.githubusercontent.com/fluent/fluent-bit/master/include/fluent-bit/flb_input.h [opened]
- https://raw.githubusercontent.com/fluent/fluent-bit/master/src/flb_input_chunk.c [opened]
- https://docs.fluentbit.io/manual/administration/backpressure [opened]

(a) Mixed. The plugin registers collectors: a timer (`flb_input_set_collector_time`), a file descriptor event, or a server socket. The engine calls the plugin's `cb_collect` when the collector fires [opened, `flb_input.h`]. Inside the callback the plugin pushes by appending records to an input chunk.

(b) The append returns an error code. If the input is paused, the append returns `-1` with a debug log ("is paused, cannot append records") [opened, `flb_input_chunk.c`]. Whether data is lost depends on the plugin and the storage type:

- With memory ring-buffer storage, the oldest chunks are dropped to make room. If that is not enough, the new data is refused [opened, `flb_input_chunk.c`].
- With filesystem storage, data is kept on disk. The input is paused [opened, `flb_input_chunk.c`].
- The backpressure page warns that some input plugins can lose data once the limit is reached, and recommends filesystem buffering [opened, backpressure page].

(c) When `mem_buf_limit` is reached, the engine calls the plugin's `cb_pause`. When flushing frees space, it calls `cb_resume` [opened, `flb_input.h` and backpressure page]. The page says the engine "won't append more data coming from the input plugin in question" [opened]. A paused HTTP-style input closes new connections without an answer, so senders must retry [opened, backpressure page].

(d) No. Routing to outputs is by tag, inside the engine.

## 8. Redpanda Connect (Benthos): `ReadBatch` and the ack function

Sources:
- https://raw.githubusercontent.com/redpanda-data/benthos/main/public/service/input.go [opened]
- https://raw.githubusercontent.com/redpanda-data/benthos/main/internal/component/input/async_reader.go [opened]

(a) The framework pulls. A framework goroutine calls `ReadBatch(ctx)`. The call returns a batch, an ack function and an error [opened, both]. `ReadBatch` blocks until there is a message, the connection is lost, or the context is cancelled [opened, `input.go`].

(b) The source never sees "downstream full". The framework sends each batch on an unbuffered channel and waits until downstream takes it. Only then does it call `ReadBatch` again [opened, `async_reader.go`]. Later the framework calls the ack function. `nil` means the message was delivered or filtered. An error means a nack [opened, `input.go`]. The doc says the ack comes "at least once, but there are no guarantees as to when" [opened, `input.go`]. Several batches can wait for acks at the same time [opened, `async_reader.go`].

(c) Return `ErrNotConnected` and the framework calls `Connect` again with backoff. `ErrEndOfInput` ends the pipeline. `Close` stops the input [opened, `input.go`].

(d) No.

## 9. Apache NiFi: `onTrigger` and `session.transfer`

Source: https://nifi.apache.org/nifi-docs/developer-guide.html [opened, first 100,000 characters]

(a) The framework pulls by scheduling. It calls `onTrigger` when the processor is scheduled and there is work. A source processor with no incoming connections always has "work" [opened]. Inside `onTrigger` the processor creates FlowFiles, calls `session.transfer` to a relationship, and calls `commit` [opened].

(b) The source never sees "downstream full". The page says that by default, if any outgoing connection is full, the processor "will not be scheduled to run" [opened]. `@TriggerWhenAnyDestinationAvailable` relaxes this to "any one destination has room" [opened]. If `onTrigger` throws, the session rolls back [opened].

(c) The framework does not schedule the processor. The processor can call `yield()` when it has nothing useful to do, for example when a remote system is down [opened].

(d) No. The processor knows relationships (named outputs), not the processors behind them.

## 10. Logstash: input plugins

Sources:
- https://www.elastic.co/guide/en/logstash/current/java-input-plugin.html [opened]
- https://www.elastic.co/guide/en/logstash/current/memory-queue.html [opened]
- https://www.elastic.co/guide/en/logstash/current/persistent-queues.html [opened]

(a) The source pushes. A Java input's `start(consumer)` runs its own loop and calls `consumer.accept(map)` for each event [opened, Java input page]. Ruby inputs push with `queue << event` [not opened].

(b) The push waits. Both queue pages say that when the queue is full, Logstash puts back pressure on the inputs to stall data [opened]. The Java input page does not say in plain words that `accept` blocks [opened]. That follows from the queue pages.

(c) `stop()` sets a flag. `awaitStop()` waits until the input has stopped. Inputs stop "asynchronously and cooperatively" [opened, Java input page].

(d) No.

## 11. GStreamer: push mode (`chain`) and pull mode (`getrange`)

Sources:
- https://gstreamer.freedesktop.org/documentation/plugin-development/advanced/scheduling.html [opened]
- https://gstreamer.freedesktop.org/documentation/gstreamer/gstpad.html [opened, characters 0 to 200,000]
- https://gstreamer.freedesktop.org/documentation/coreelements/queue.html [opened]

(a) Both modes exist.

- Push mode is the default. An upstream element calls `gst_pad_push()`. That calls the downstream element's `chain` function on the same thread [opened, scheduling page]. The page says the data flow starts "somewhere upstream when it pushes out a buffer" [opened].
- Pull mode: a downstream element runs its own task thread and calls `gst_pad_pull_range()`. The upstream element's `getrange` function serves these calls as random-access reads. Demuxers, parsers, some decoders and some audio sinks use this [opened, scheduling page].
- The mode is chosen at activation (READY to PAUSED). An element asks upstream with a SCHEDULING query. It uses pull mode only if upstream supports seekable pull. Otherwise it uses push [opened, scheduling page].

So pull mode is for random-access sources such as files. Push mode is for live or streaming data.

(b) `gst_pad_push()` returns a `GstFlowReturn`, which is the downstream element's answer. It is `NOT_LINKED` if there is no peer [opened, `gstpad.html`]. `gst_pad_chain` returns `FLUSHING` if the pad is flushing [opened, `gstpad.html`]. With a `queue` element downstream, a push into a full queue blocks the pushing thread. If the queue is set to "leaky", it drops new or old buffers instead [opened, queue page]. I did not find the full `GstFlowReturn` definitions on the page parts I read.

(c) Flushing and EOS. The default event handler pauses the pad's task before it forwards EOS [opened, `gstpad.html`]. From general knowledge, a source's task pauses itself when a push returns a non-OK value [not opened].

(d) No. A pad has one peer. Fan-out uses a separate `tee` element [not opened].

## 12. Reactive Streams: `request(n)` and `onNext`

Source: https://github.com/reactive-streams/reactive-streams-jvm/blob/master/README.md [opened]

(a) The publisher pushes `onNext`, but only after the subscriber asks for items with `request(n)` [opened]. Data flows by push, and demand flows by pull.

(b) Nothing to refuse. The publisher must never send more `onNext` calls than were requested (rule 1.1) [opened]. With no demand, the publisher holds or drops the data. That choice is the publisher's [not opened: the spec leaves it to the implementation]. The spec says back pressure is integral "to allow the queues which mediate between threads to be bounded" [opened].

(c) The subscriber calls `cancel()`. After that, `request` does nothing and the publisher must stop [opened].

(d) Yes. Each subscriber has its own subscription and its own demand. The publisher decides whether to send to each one separately or to all of them together (rule 1.11) [opened]. So the publisher must balance across subscribers itself.

## 13. Apache Beam: `UnboundedReader.advance` and splittable DoFn

Sources:
- https://beam.apache.org/releases/javadoc/current/org/apache/beam/sdk/io/UnboundedSource.UnboundedReader.html [opened]
- https://beam.apache.org/documentation/io/developing-io-overview/ [opened]
- https://beam.apache.org/documentation/programming-guide/ [opened, but the splittable DoFn section was not in the parts I read]

(a) The runner pulls. It calls `start()`, then `advance()` and `getCurrent()` [opened, Javadoc]. `advance()` returns `false` when no input is ready now, not when the source has ended. The Javadoc says later calls "may return true once more data is available" [opened].

(b) The source never sees "downstream full". The runner decides when to call `advance()`.

(c) The runner stops calling. It takes checkpoints with `getCheckpointMark()` [opened, Javadoc].

(d) No.

Change: the IO overview page says splittable DoFn replaces `BoundedSource` and `UnboundedSource`. It is required for new Java and Python unbounded sources [opened, overview]. The reasons given are checkpointing, watermark control, backlog tracking, progress and size estimates, dynamic rebalancing and initial splitting [opened, overview]. In a splittable DoFn, the runner calls the process method with a restriction. The method claims positions with `tryClaim` and can hand back control with `ProcessContinuation.resume()` [not opened]. The runner still drives the source, so Beam stayed in "the framework pulls".

## 14. Apache Pulsar IO: `Source.read()` and `PushSource`

Sources:
- https://pulsar.apache.org/docs/next/io-develop/ [opened]
- https://raw.githubusercontent.com/apache/pulsar/master/pulsar-io/core/src/main/java/org/apache/pulsar/io/core/PushSource.java [opened]
- https://raw.githubusercontent.com/apache/pulsar/master/pulsar-io/core/src/main/java/org/apache/pulsar/io/core/AbstractPushSource.java [opened]

(a) The basic `Source` is pulled. The runtime calls `read()`. The page says that if there is nothing to return, the implementation "should be blocking rather than returning null" [opened, io-develop].

`PushSource` is an adapter for sources that want to push. The source calls `consume(record)`. Records go into a bounded `LinkedBlockingQueue` (default length 1000). The class's own `read()` takes records from that queue [opened, `AbstractPushSource.java`].

(b) The push waits. `consume` uses `put()`, so it blocks when the queue is full [opened, `AbstractPushSource.java`]. `notifyError(ex)` puts an error marker into the same queue. The error reaches the runtime only when `read()` reaches it [opened, `AbstractPushSource.java`]. Each record has `ack()` and `fail()` [opened, io-develop].

(c) `close()` stops the source [opened, io-develop names it but does not describe it].

(d) No.

Pulsar keeps the framework-pull contract at its core. It offers push only as a helper class built on a blocking queue.

## 15. Aeron: `Publication.offer()`

Source: https://raw.githubusercontent.com/real-logic/aeron/master/aeron-client/src/main/java/io/aeron/Publication.java [opened]

(a) The sender pushes. It calls `offer(buffer)` [opened].

(b) The call never waits and never drops data silently. The Javadoc says `offer` and `tryClaim` are non-blocking [opened]. On failure, `offer` returns a negative code instead of a new stream position [opened]:

- `NOT_CONNECTED`: no subscriber is attached. The doc says this can be intermittent "as subscribers come and go" [opened].
- `BACK_PRESSURED`: subscribers are not keeping up [opened].
- `ADMIN_ACTION`: an admin action, such as log rotation, caused the failure. The doc says the offer should be retried [opened].
- `CLOSED`: the publication is closed and must not be used [opened].
- `MAX_POSITION_EXCEEDED`: close the publication and add a new one [opened].

The sender owns the decision for each code. The file does not give a retry or idle policy for `NOT_CONNECTED` or `BACK_PRESSURED` [opened]. From general knowledge, Aeron applications retry in a loop with an idle strategy, or drop or count the message [not opened].

(c) There is no framework that pauses the sender. The sender sees `BACK_PRESSURED` and decides what to do.

(d) Partly. The sender does not see single subscribers. It does learn "no subscriber" (`NOT_CONNECTED`) and "the slowest subscriber is behind" (`BACK_PRESSURED`). Flow control decides which subscriber sets the limit [not opened].

---

## Groups

The framework pulls: the framework calls the source when it is ready. The source never sees "full".
- Kafka Connect (`poll`)
- Flink FLIP-27 (`pollNext` plus `isAvailable`)
- Beam (`advance`, and also splittable DoFn)
- Redpanda Connect (`ReadBatch`)
- NiFi (`onTrigger` is not scheduled while an output is full)
- Pulsar `Source.read`
- GStreamer pull mode (`getrange`), used only for random-access sources
- Telegraf plain inputs (`Gather` on a timer)
- Reactive Streams demand (`request(n)`) is a pull of permission, with push of data

The source pushes and the call waits: the hand-over blocks until there is room.
- Flink old `SourceFunction` (`collect`; blocking is [not opened])
- Vector (`send_*` awaits; an optional timeout turns the wait into an error)
- Telegraf service inputs (`AddFields` channel send)
- Logstash (queue back pressure stalls inputs)
- Pulsar `PushSource` (`consume` uses `put`)
- GStreamer push mode into a full `queue`
- Debezium engine to the application handler (the engine waits on the handler; [not opened])

The source pushes and gets a refusal it must handle: the call returns at once with a code.
- Aeron (`BACK_PRESSURED`, `NOT_CONNECTED`, `ADMIN_ACTION`, `CLOSED`)
- OpenTelemetry Collector (an error from `Consume*`, which the receiver turns into a retryable or permanent answer to its client)
- Fluent Bit (append returns `-1` while paused, plus `cb_pause` and `cb_resume` callbacks)
- GStreamer push (`GstFlowReturn`, for example `NOT_LINKED` or `FLUSHING`)

The source pushes and data may be dropped.
- Fluent Bit with memory ring-buffer storage (oldest chunks dropped), and some plugins after the limit
- GStreamer with a leaky `queue`
- Debezium with the simple `Consumer` handler (a record whose handler throws is skipped)

Systems that moved:
- Flink moved from "the source pushes and the call waits" to "the framework pulls". FLIP-27 gives these reasons: the checkpoint lock, the threading model (mailbox), implicit splits, mixed discovery and reading, and separate batch and streaming code. Back pressure was not the main reason.
- Beam moved from `UnboundedSource` to splittable DoFn. Both are runner-driven. The reasons are splitting, checkpointing, watermarks and rebalancing.
- Pulsar kept pull at its core and added `PushSource` as a blocking-queue adapter for sources that are push by nature.

What I could not confirm:
- That Flink's old `collect` blocks under back pressure.
- That a Debezium handler blocks the engine.
- That a Kafka producer buffer-full appears as a retriable exception in the Connect loop.
- The full `GstFlowReturn` list.
- The details of splittable DoFn (the guide section did not load).
- How the OTLP HTTP handler uses the mapping. I read only the gRPC trace path and the mapping functions.

## Summary table

| System | (a) Who calls whom | (b) Hand-over when downstream is full | (c) Pause or stop | (d) Source knows consumers? | Group |
|---|---|---|---|---|---|
| Kafka Connect | Worker calls `poll()` | Not polled; worker retries the send itself | `awaitUnpause`; `stop()` from another thread | No | Framework pulls |
| Flink old `SourceFunction` | Source calls `collect` | Waits [not opened] | `cancel()` flag; interrupt | No | Push, waits (deprecated) |
| Flink FLIP-27 | Mailbox thread calls `pollNext` | Not polled | Stop polling; `pauseOrResumeSplits` | No | Framework pulls |
| Debezium engine | Engine calls `handleBatch` | Engine waits on the handler [not opened]; `Consumer` errors skip the record | `close()` | One handler | Push, waits |
| Vector | Source calls `send_*` | Awaits; optional timeout gives `Timeout`; `Closed` | Shutdown signal; `Closed` | No (named outputs only) | Push, waits |
| OTel Collector | Receiver calls `Consume*` | Error returned; mapped to retryable or permanent for the client | Retryable answers to the client; `Shutdown` | No (one next consumer) | Push, refusal |
| Telegraf | Agent calls `Gather`; service input calls `AddFields` | Channel send blocks; tracking gives delivery results | `Stop()` | No | Pull on timer / push, waits |
| Fluent Bit | Engine calls `cb_collect`; plugin appends | Append returns `-1` while paused; ring buffer drops oldest | `cb_pause` / `cb_resume` | No | Push, refusal (may drop) |
| Redpanda Connect | Framework calls `ReadBatch` | Next read waits until downstream takes the batch; ack or nack later | `ErrNotConnected`, `Close` | No | Framework pulls |
| NiFi | Framework calls `onTrigger` | Not scheduled while an output is full | Not scheduled; `yield()` | No (relationships only) | Framework pulls |
| Logstash | Input calls `accept` / `queue <<` | Blocks (queue back pressure) | `stop()` / `awaitStop()` | No | Push, waits |
| GStreamer push | Upstream calls `gst_pad_push` | Returns `GstFlowReturn`; blocks at a full `queue`; leaky queue drops | Flush, EOS; task pause | No (one peer) | Push, waits or refusal |
| GStreamer pull | Downstream calls `getrange` | Downstream decides when to pull | Downstream task | No | Framework pulls |
| Reactive Streams | Subscriber calls `request(n)`; publisher calls `onNext` | Publisher may not send without demand | `cancel()` | Yes (one subscription each) | Demand pull, data push |
| Beam | Runner calls `advance` (now splittable DoFn) | Not called | Runner stops; checkpoints | No | Framework pulls |
| Pulsar `Source` | Runtime calls `read()` | Not called | `close()` | No | Framework pulls |
| Pulsar `PushSource` | Source calls `consume` | Blocks (`put` on a queue of 1000) | `close()` | No | Push, waits |
| Aeron | Sender calls `offer` | Never waits; returns `BACK_PRESSURED`, `NOT_CONNECTED`, `ADMIN_ACTION`, `CLOSED` | None; the sender decides | Partly ("none" and "slowest is behind") | Push, refusal |
