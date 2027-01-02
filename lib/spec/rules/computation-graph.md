# The Computation Graph: the rules as they stand

This page is the current design, whole. It has no history and no replaced ideas.

- The page has three parts. Sections 1 to 3 are the plumbing: the state of a component, what a graph is made of, and why a component waits. Sections 4 to 9 are the flow of data. Section 10 is the two together, in a graph that changes while data flows.
- The models of these rules are in `lib/spec`, the folder above this one, and an accepted model is the rule that DrasiLib's code must follow. `component_state.qnt` has section 1, `graph_topology.qnt` section 2, `dependency_wait.qnt` section 3, `mcg.qnt` and `lcg.qnt` sections 4 to 9, and `graph_flow.qnt`, `graph_flow_logged.qnt` and `unit_flow.qnt` section 10. The two models of section 11 are `drasilib_unit.qnt` and `unit_change.qnt`. The owner accepted all ten: the first five by 2026-12-28, and the other five on 2026-12-29.
- A rule changes here first, in the same turn in which the owner changes it. A change of a rule is a change of an accepted model, so the owner agrees to it first. The models are then changed to match, and their checks are run.
- The owner's own words for each rule, with their dates, are in `decisions.md`. So is everything that was replaced. The table at the end says where.
- A rule marked † was added by Claude to make the rules complete. The owner did not decide it on its own, so it stays marked. He accepted the models that hold these rules.
- The header of each model lists its rules. `mcg.qnt` and `lcg.qnt` list theirs in the words of this page. Each check in a model names the rules that it tests.
- The two pictures on this page are written by `../pictures.py`, from the state table of `component_state.qnt` and from the rules of this page. They add no rule.
- `../rules.py` reads this page and the six models. It fails when a rule here has no check and section 12 does not say why, when a check names a rule that is not here, or when the rules in the header of a model are not the rules of this page. It writes `rules-and-checks.md`, which says which checks test each rule.

Two pairs of words mean the same two ends of a connection. The plumbing says producer and subscriber. The flow says sender and reader.

The example: `orders` is a source. `big-orders` and `rush-orders` read `orders`, and `all-orders` reads both. `audit` is another reader of `orders`. `email` reads `big-orders`. `left` and `right` are two sources that feed `joined`. `disk` is the store of a logged graph, and a store that a component can be built with.

## 1. The state of a component

![The states of a component and every change of state](component-states.svg)

- **P1. One state.** A component has one state at a time. The states are Pending, Creating, CreationFailed, Blocked, Stopped, Starting, Running, Quiescing, Quiesced, Stopping, Failed and Disposing. Pending means that the component cannot be built yet. Blocked means that it is built, and a part that it connects to is missing or does not fit. Stopped means that it can start. Health is not a state.
- **P2. Hooks.** A component has six hooks: initialize, start, pause, resume, stop and dispose. The graph calls a hook only in the states that are listed for it, and a component moves only along the listed changes of state.
- **P3. The graph decides the state.** A component runs the hook that it is given, and answers with success or an error. A failure of a started component stops it at once, without a drain, and it is then Failed. A component at rest, Stopped or Blocked, becomes Failed directly, with no hook, in two cases: its object refuses a new setting, or its damaged object comes back when a change is put back. An object that a failure damaged is never started again. A component leaves the graph only from Disposing.
- **P4. What a component depends on.** A component depends on the resources that the graph provides for it, and on its producers being in the graph. It never depends on a subscriber. What a producer does is not a dependency: a producer that is not built, has stopped or has failed changes nothing in the state of its subscribers. A subscriber stays Running and waits for its data, and it can be Running before its producer is.
- **P5. A producer leaves the graph.** The request for a change says how the change stops components: drain-then-stop, which is used when the request does not say, or stop. That holds for every component that the change stops. With drain-then-stop what is removed finishes from the producers to the components after them. A component that is removed finishes its work first, and its started subscribers run on meanwhile, so that they get what it still sends. Then each of them finishes its work, is stopped, and is Blocked when it stays in the graph. A component that takes input from several components that are removed runs on until the last of them has finished, also when it is removed itself. A component has finished when its `stop` has returned or has failed for good, so also while the removal waits for a clean-up that failed. One that is at rest or not built when its removal begins finishes nothing: what waits for it is lost, and its subscribers are told to finish now. A component that is removed is disposed for that only when no started component takes input from it any more. When it is being disposed for a replacement already, that goes on, and then it waits in Pending, without an object. A component works for a removal as long as it is removed, or takes input from one that is, and has not finished. Until then no change stops it or a component before it for an update, and none gives one of them a new object or adds a component before it, whatever that change says about stopping. A build that has begun goes on, and the graph takes its object only after that. A new object can begin its output again (B7), also the one of a component that is added again, and that would take away what a component after it has still to finish. An update at any other place of the graph goes on. An update that has begun goes on too: the graph has stopped a component for it, and is to start it again. A component after that one waits for it (S1), so it is told to finish for a removal only when that one works again or has failed. A removal holds nothing else back: when its clean-up has failed for good it waits for a person, and every other change goes on. It is the same when the `stop` of a subscriber of it has failed for good (what that can lose: G5). (What waits here and what goes on is Claude's reading, for the owner's review.) With stop, the component and its started subscribers stop at once, in the step that accepts the request, and those subscribers are Blocked. A `stop` that runs already keeps its way. With either, no subscriber is started from the moment the removal begins. It starts again when the producer is in the graph again.
- **P6. A resource goes away.** A component that is built with a resource is disposed before the resource is released, and waits in Pending. The resource is released only when no object that was built with it is left. So a component whose clean-up waits for a person holds the resource, and every other user of it waits. This is the one way in which a subscriber can hold back its producer.
- **P7. A connection that does not fit** is accepted. The subscriber is Blocked, and its producer is not held back.
- **P8. Retries.** One setting gives the number of retries. The graph retries a failed creation, a failure of a started component and a failed stop or dispose by itself, up to that number. After that the component waits for a request.
- **P9. Requests.** A request is valid only in the states that are listed for it, and every other request is refused. A request for what is already so is valid, calls no hook and changes nothing: a start for a component that starts or runs, and a stop for a component that is at rest or not built yet and is not to run. (A start for a component that is being removed is refused, also while that one still runs: it will not run again.) No request stops, pauses or restarts a component that is being removed: it finishes when it is its turn (P5). (Claude's reading, for the owner's review: rule 62 of `drasilib-as-a-unit.md`.) A start or a stop for a component that is Blocked or not built yet calls no hook: it records whether the component is to run. After a failed creation neither is valid, and the request there is to create again. A change that adds, restarts or replaces a component, or that takes the resource of one, waits as long as that component, or one after it, works for a removal (P5). A start for a Failed component ends its failure. (One that is Failed because its object refused a new setting is not started again, and that start is refused: rule 17 of `drasilib-as-a-unit.md`.) While its producer is not in the graph, it calls no hook: the component is to run and is Blocked.
- **P10. What a component keeps.** The saved state of a component is kept through every stop, failure, replacement and shutdown. Only the removal of the component erases it.
- **P11. A node that waits for its change.** A change that is applied as a whole adds the node of a new component at once, or as soon as no component after it works for a removal (P5), and builds nothing for it until the change is applied. Until then the node is Pending and the graph takes no step for it. For its subscribers it is not in the graph yet.
- **P12. The status of the graph** is Changing while the graph has a step of its own to take, and Settled otherwise. Settled does not mean that the graph works.
- **P13. What needs fixing.** For every component that does not run, the graph can say why: a problem at the component itself, a producer that is not in the graph or is leaving it, or a component that holds the resource that it waits for. Each problem names the request that fixes it, and that request is valid. A component that is started has no cause. A component that is being removed is on the list of what needs fixing only when its clean-up has failed. When the graph is Settled and nothing needs fixing, every component that is to run is Running.
- **P14. Shutdown.** A shutdown stops every started component with a drain and disposes every object. A clean-up that had failed for good is called once more, and a component whose removal was accepted is still told to erase its data. After a shutdown no object is left, apart from one whose clean-up has failed for good again. That object stays until the shutdown is asked for once more, which calls the clean-up again. It is the only request that is left then.

## 2. What a graph is made of, and a change of it

- **K1. The parts.** A graph is made of components, connections and resources. A component has a role and a kind. A resource is a state store, a secret store or an identity provider. A component has ports, each with a direction and a kind, and slots, each of which binds it to a resource. Every part has a name of its own.
- **K2. A connection** joins an IN port of one component, the subscriber, to an OUT port of another, the producer. It has no parts of its own. It fits when the producer has the OUT port that it names, of the kind of the IN port. Nothing else is asked of a connection. A component names its bootstrap provider in the same way.
- **K3. Roles.** Each role has its own ports. A source has no producer, and a reaction has no subscriber.
- **K4. What a component requires and provides.** A kind lists what its components provide and what they require, and a component declares its claims within those lists. A claim is at the component or at one of its slots.
- **K5. The match.** A requirement is matched in two places: a slot against the resource that is bound to it, and the component against its scope, which is what the host and its providers give.
- **K6. No cycle.** The connections of a graph have no cycle.
- **T1. What is refused.** A change is refused only for a fault of the entry that it applies, and only for a fault that this entry decides: a kind or a setting that does not exist, a slot that the kind does not have, a required slot that is not bound, a connection into an IN port that the kind does not have, a scope requirement that only the host can meet, a connection that closes a cycle, or a kind whose plugin is not installed. A refused change changes nothing. No change is refused for what another component requires.
- **T2. What waits.** A part that is absent, or that is present and does not fit, is never a fault. The component that has the requirement waits, and a finding says why. A component that waits for a resource or for its scope cannot be built. A component that waits for a producer, or whose connection does not fit, cannot start. A plugin that goes away after its components were accepted is such an absent part.
- **T3. A removal is never refused.**
- **T4. Matched again.** A requirement is matched again whenever a part that decides it changes, by the same rules.
- **D1. Every wait has a finding.** Every reason why a component cannot be built or cannot start is a finding. A component without a finding has everything that the parts of the graph must give it.
- **D2. What a finding says.** A finding names the component that waits, what is wrong, the other part, and what that part must provide and does not. It says whether the component cannot be built or cannot start.
- **D3. When a finding changes.** A finding names every part that decides it. It comes and goes only with a change of the component that it is at, or of a part that it names.
- **V1. Validation** is the check without the change. It answers from the graph and the proposed graph alone: whether the change is accepted, the faults of a refused change, and the findings that an accepted change makes and clears. Applying the change gives the same answer.
- **V2. What needs fixing** is the same function: the findings of the graph as it is.

## 3. Why a component waits

- **W1. One graph, two views.** The state of a component and the findings of the definition are about one graph. What the rules of section 1 take as given is what the findings of section 2 say: which component reads which, which connections do not fit, and which components are built with a part that can go away.
- **W2. Cannot be built.** A component with a finding that holds its build is Pending. It never starts or runs.
- **W3. Cannot start.** When nothing is in progress, a component with a finding that holds its start is Blocked, and every Blocked component has such a finding. (While something is in progress, such a component can still run: `email` runs on behind `big-orders`, which is being removed, until `big-orders` has finished: P5.) A producer that is in the graph and does not run, or cannot be built, is not a finding and blocks nothing.
- **W4. One answer.** The list of what needs fixing and the findings name the same problem.

## 4. A component and its data

![The inside of a component, and the rules of its data](component.svg)

- **C1. Ports.** A component has IN ports and OUT ports. An IN port subscribes to one OUT port. An OUT port can have many subscribers. The same rules hold between any two components.
- **C2. The buffer of an OUT port.** A component pushes a record onto the buffer of an OUT port. Nothing asks a component for its next record. The record is stored once, and each reader has its own position in the buffer. A record leaves the buffer when every reader is past it.
- **C3. What an OUT port carries.** An OUT port can have a schema and a chain of transforms. The component creates the data, the transforms run, and the result is checked against the schema. Every reader of the port gets the record in that form. A record that does not match does not go onto the buffer. The component gets the error at once, and must fail or send the record in the right form.
- **C4. An IN port** can have a chain of transforms for the records that come in.
- **C5. The join.** Every component has a join, which the system provides. It takes the next record from across the IN ports and puts it into one inside buffer. It keeps the order of each sender. When another sender lags, a record waits at most one window, which can be set, counted from when it arrived. `left` is quiet and the window is 200 milliseconds: each record of `right` reaches `joined` 200 milliseconds after it arrived, however many there are. When `joined` itself did not work in that time, the window counts from when it works again. So `left`, which comes back with it, has one window to give its first record. A record that comes after its place in the time order has passed is still delivered, marked late and counted. The component processes strictly from the inside buffer.
- **C6. One step.** A component reads one record, changes its state and sends to its OUT ports, all as one transaction. For each record in, it sends zero or one record to each OUT port, by its own logic.
- **C7. Stores.** A component can use a state store and an index store, or none.
- **C8. Two times.** Source Time is the time in a change. Graph Time is the current time.
- **C9. The id of a record** is a chain of (component, port, epoch, sequence number), one link for each record back to the source change.
- **C10. Delayed work of a query.** The part of a query that delays a record keeps its entries in the query's own store. When an entry is due it sends a due notice to the query through a port.

## 5. When a component stops, fails or waits

- **S1. The single rule.** When a component stops, fails or waits, the graph tells its readers the Graph Time at which it ceased processing. Each of those readers processes every available record that was logged before that Graph Time. It then puts its position in each input buffer back to the record it must process next, drops its inside buffer, and waits. The same now happens to its own readers. (Added by Claude on 2026-12-31, for the owner's review: a sender that leaves the graph for good holds nobody back, and neither does a reader of it that has stopped because of that. Nothing more comes from it until it begins again. See G5.)
- **S2. Working again.** A component works again only when all its IN ports show normal operation.
- **S3. A sender never waits for a reader.** At a full buffer the oldest record goes. A reader that was not past it has lost its place. That reader is in error: the error says that it was too slow to keep up with its inputs, and the graph shows which input caused it. The graph never starts it again by itself. A person starts it, and it then starts completely (B6). Its readers wait, by S1. This is the same for every reader: one that is slow, one that waits under S1, one that is stopped or has failed, and one that still loads. In a logged graph a sender can wait for `disk` (L6). That is no wait for a reader.
- **S4. The graph identifies slow readers.** It has logic for this. It can compare the processing rate of a sender with the rates of its readers, and it can find the readers whose positions stay toward the end of a buffer. It uses what each reader is doing (S7), so a reader that only waits is not called slow. An operator can give a slow reader a source of its own.
- **S5. Coming back after a failure.** A component that fails keeps its state and its position. When it comes back it goes on from where it was. If its sender has pushed it off the buffer in the meantime, it is in error under S3. The same holds for a component that the user stops and starts again.
- **S6. When the rule applies.** The single rule (S1) applies to a component in two cases: the component is not Running, in the words of the plumbing, or it waits because of the rules of the data flow.
- **S7. What a sender can know.** At run time a component can find out, for each reader of each of its OUT ports, where the reader is in the buffer, how many records a second it processes, and what it is doing: it processes, it loads, it waits for another sender, or it is stopped or has failed. A developer can use this, for example to slow the component down.
- **S8. The size of a buffer.** A component can make the buffer of any of its OUT ports larger or smaller at any time. A buffer never holds more than its size. When a reduce leaves it over its size, the oldest records go, as at a push (S3): a reader that was not past them has lost its place and is in error.
- **S9. A check before a push.** When a component pushes a record, it can check whether the push would make a reader lose its place. It can then make the buffer larger first.

## 6. How a component that is not a source starts

The user chooses one of three ways for each component.

- **B1. No bootstrap.** The component starts empty and processes what its inputs send from then on.
- **B2. From its inputs (the default).** The component asks each sender for its current state. The sender provides a stream, and the component pulls from it. The streams go through the transforms of the IN ports, as if they came through the port, and are processed in order. A record of starting data has the Source Time of the real change if that is known, and otherwise Source Time 0, so that a new record always updates it.
- **B3. From a bootstrap provider that the user names.** The component pulls a stream from the provider. The user is responsible for the data, and it is not transformed. The component is ready to be sent data only after this.
- **B4. Where the stream of B2 ends.** The stream ends with the state. It gives the position in the sender's buffer that matches the state. The changes from there come the normal way.
- **B5. A reader that is still loading under B2** keeps its position in the sender's buffer. The sender does not wait for it (S3).
- **B6. A complete restart.** The component throws away all its state and starts again by its way, from all its inputs.
- **B7. A complete restart goes on down the graph.** When a component restarts completely, it begins its output again. Each of its readers restarts completely too, by its own way.

## 7. The switch

- **F1. Plumbing and flow are separate.** Building and connecting a component is one thing. Whether data flows through it is a switch. Data flows through a component only when it is Running and its switch is on.
- **F2. Three commands** set the switch: start, stop and drain-then-stop. A drain processes what was waiting when it was asked for, and then the switch is off. A stop is valid during a drain: it ends the drain at once, the component gives back what it read and has not processed, and the switch is off.
- **F3. No retry at a port.** A push by a component whose switch is off is refused with the reason. The port keeps nothing and tries nothing again.

## 8. The two graphs

There is one choice for the whole graph: memory or logged. A component is usable in both.

- **M1. The memory graph (mcg)** logs none of the data that flows. After a restart of the process every component starts again by its way (B1 to B3). A component can still use a persisted state store.
- **L1. The logged graph (lcg) has one line of writes.** Each step of a component goes to `disk` whole: its state, its positions and what it sent. Steps reach `disk` in the order they happened.
- **L2. How far ahead.** One setting counts steps: `disk` may be that many steps behind the graph. At zero every step is stored as it happens.
- **L3. The two edges wait for `disk`.** A source answers "accepted" for a change only when `disk` has it. A reaction is given a record only when `disk` has it.
- **L4. After a crash** the graph is as `disk` has it: an earlier moment of the whole graph, never a half. Each component goes on from there.
- **L5. Only by definition.** A logged graph refuses a component that the host hands over as an object.
- **L6. A sender drops only what `disk` has.** A push at a full buffer drops the oldest record (S3), and a reduce drops the oldest records (S8). In a logged graph a push or a reduce that would drop a record that `disk` does not have waits for `disk`. So a sender can be ahead of `disk` by as many records as its buffer holds, and no more. A reader loses its place only for a record that `disk` has. A sender still never waits for a reader.

## 9. What Claude added to the flow (†)

The owner accepted these with the two models on 2026-12-28, as a part of them. He did not decide them one by one, so they stay marked. Each is the simplest behaviour that agrees with the rules above.

- **† A1, for S1.** The Graph Time of a record is the Graph Time at which it was pushed onto its buffer.
- **† A2, for C2 and S1.** "Past it" means processed. A record that the join has read into the inside buffer stays in the sender's buffer until the component has processed it. So the position can be put back.
- **† A3, for S3 and B2.** A reader that has not started yet has no position, and nothing is kept for it. When it starts, it loads the state as it is then.
- **† A6, for B7.** The buffers of the component's OUT ports begin again with a new epoch. That is how each of its readers knows that it must restart completely. Such a reader is not in error under S3: no push moved it off a buffer.
- **† A7, for B2.** A sender can give its state when it has its own starting data, has not failed, has not lost its place and is switched on. A sender that waits can still give it.
- **† A8, for B2 and S1.** A reader that is loading goes on with its load when a sender waits. When a sender stops or fails during the load, or the reader itself is stopped or fails, the reader gives up the load and starts again later.
- **† A9, for B1 and B3.** A component that does not load from its inputs takes its position at the end of each sender's buffer at the moment it is ready.
- **† A10, for B3.** A bootstrap provider is not a sender. It has no OUT port and no buffer.
- **† A11, for S5 and S1.** A component that fails or is stopped gives back what it had read. A component that comes back while a sender has ceased is in the place of a reader that has just been told: it processes what was logged before, and then waits.
- **† A12, for F2.** A drain and the single rule use the same test: the component processes the records that were logged before a Graph Time. A drain is over when the component has processed every record that it may process. So a component does not begin to wait for a sender in the middle of a drain: the drain is over, and the switch is off. A drain is over at once where there is nothing to finish: in a source, in a component without its starting data or its place, and in a component that waits for a sender. A start during a drain ends the drain, and the component goes on.
- **† A13, for M1.** After a restart of the process each switch is as the user left it. A drain that was running is over.
- **† A14, for L1.** Every other change of a logged graph goes through the same line of writes: a command of the user, a start, a complete restart, a change of the size of a buffer (S8). What a component has read and not processed, its waiting and its failure are not stored.
- **† A15, for L3.** A reaction takes its position in a sender's buffer, and the state of a sender, only when `disk` has every step of that sender. So the starting data of a reaction waits for `disk` too.
- **† A16, for L4.** A crash begins no new epoch. A record that is made again has the id of the record that was lost, and the lost record was given to no reaction. The outside pushes again each change whose push `disk` does not have. A component that had not finished its load begins it again.

## 10. Plumbing and flow together

- **G1. Who takes part in the flow.** Data flows through a component only while it is Running and its switch is on (F1). In every other state it has ceased processing, and the single rule (S1) applies to its readers (S6).
- **G2. A sender that does not run.** A sender that is not built yet, has stopped or has failed changes nothing in the state of its readers (P4). A reader stays Running, no hook is called on it, and it waits: under S1, or until it can begin when it has no place yet (B2, G10). It goes on by itself when the sender runs again. A reader can be Running before its sender is.
- **G3. The switch is the user's.** A command sets the switch of a component in any state, and it has its effect while the component is Running (F1, F2). A stop, a failure and a new start of the component leave the switch as the user set it.
- **† G4. A stop with a drain, and a stop at once.** When the graph stops a component in the normal way, the component drains as under F2: it processes the records that were logged before the stop was asked for, and the stop is over when the drain is over. A component that is paused drains too, because a pause is a moment of an update and not the wish of a person. One that the user has switched off has no drain: its switch says that no data flows (G3). (Both are Claude's reading, for the owner's review.) A stop after a failure, and a stop by a change that says stop (P5), ends the processing at once. In both cases the component gives back what it had read (A11), so the same component goes on with it when it runs again.
- **† G5. A component that is gone.** A component whose object is disposed has no position, and no sender keeps a record for it. The buffers of its OUT ports stay for its readers, which finish the records that were logged before it ceased (S1). A component that is removed with drain-then-stop finishes its work first (P5). So a subscriber of it also gets what it sends until then, finishes what it can, and is then Blocked. A component that leaves the graph for good holds no reader back, and neither does a reader of it that has stopped because of that: once it is off, nothing more comes from it until it begins again. So their readers do not wait for them (S1). They go on with what their other senders log, until they finish themselves. So a reader of several components gets what each of those that are removed sends. While such a component only waits, or is paused, its readers wait for it as for every other one: it can go on and send a record with an earlier Source Time, and a join must not overtake that. When such a component begins again, it counts as every other one. When the `stop` of a component that is removed has failed for good, nothing more is taken from it. (Claude's reading, for the owner's review.) With stop, what waits for the component that is removed is not processed, and what its subscribers had not processed of its output is lost. What they had not processed of another sender stays in the buffer of that sender, and they keep their place there (A11), unless that sender is removed too. Apart from what a failure ends (G4), drain-then-stop loses a record in these cases: (1) A reader waits for another sender, which stays in the graph: a person has stopped it, it is paused, has failed or is switched off, its object is gone, or it has still to load its starting data. What the reader had not processed of the sender that leaves is lost. That is the owner's decision (line 98 of `decisions.md`). The other cases are Claude's reading, for the owner's review. (2) A component does not run when it is removed: it is at rest, also when a person had stopped it, it is starting, or the user has switched it off. It finishes nothing, and what waits for it is lost. (One that is paused finishes like one that is Running: G4.) (3) A component that is removed waits itself, as in (1). What waits for it is lost. (4) A reader of a component that is removed is at rest, is starting or is switched off, has still to load its starting data, or had begun to finish before that component has ended (A12). It does not get the rest. (5) A reader has to begin again, because a sender of it begins again (B7). That one had begun again before the removal, or had stopped for a new object that does not keep its data. Or the reader stays in the graph and its own `stop` has failed for good: then it holds nobody back (P5, P6), and a sender of it can begin again. While a component works for a removal (P5), no component before it restarts completely (B6): its output would begin again, and that one would lose what it has still to finish (B7). (Claude's reading too.)
- **G6. A new object, and the data of the component.** A component that keeps its data goes on, and a component that has lost its data begins again. A component that is only stopped and started is the same object with its data: it goes on from where it was, and its numbers continue. Before a planned change the component is asked what gets lost by the change. If it answers that it can keep its data, it keeps its data: its new object goes on from where the old object stopped, as after a stop and a start. In every other case a new object in a graph that logs nothing begins again: it starts by its way of starting (B1 to B3), as in a complete restart (B6), its output begins again with a new epoch and its numbers begin again, and each of its readers restarts completely (B7, A6).
- **G7. Every wait has a cause.** When nothing more can happen by itself, each component has processed everything, or the graph names a component at or before it that does not process: one that is not Running, with its cause under P13, or one whose switch the user has off. The flow never stops by itself.
- **G8. Why a graph has no cycle.** Two components that read each other never get their starting data: each waits for the state of the other (B2, A7). Both are Running and nothing needs fixing, so nothing would name the cause. This is why the graph refuses a cycle (K6, T1).
- **G9. A reader in error is Failed.** When a component that is Running has lost its place (S3), the graph fails it: it calls `stop` with `StopMode::Abort`, the component is Failed with a failure that the graph does not retry, and the list of what needs fixing names it. A start request of the user ends the error: when the component is Running again, it starts completely (B6). A component that is not Running when it loses its place is failed in this way when it is Running again (S5). So a reader that the user stopped, and that its sender pushed off meanwhile, is Failed first when the user starts it, and a second start request ends the error: the user always sees the failure and its cause before the reader loads everything again. The error ends too when the object of the component is gone (G5).
- **G10. When a component takes its place.** A component that does not load its starting data from its inputs (B1, B3) takes its place on its inputs (A9) only when each of its senders has an object. Until then it reads nothing, also from a sender that runs, and the graph names the cause of the wait: the sender without an object (G7). So the first object of a sender restarts no reader. A later new object of a component that lost its data still begins again, and its readers restart (G6). The price: a reader of two senders waits until both have an object.

In a graph that logs its data the two together are `graph_flow_logged.qnt`. It keeps G1 to G4, G7, G9 and G10, and it has these rules where `disk` makes a difference.

- **† LG1. The flow follows the states through the line of writes.** Each change of the flow that follows a state goes onto the line of writes, as a command does (G1, G3, G4, A14). While the flow has not followed the states, only `disk` takes a step.
- **† LG2. A new object goes on.** The data of a component outlives its object (P10, L4). A new object of a component that stayed in the graph goes on from the positions, the buffers and the numbers that the graph has for it. It begins no new epoch, and no reader loses its place.
- **† LG3. Only a removal erases.** When a component leaves the graph, the graph releases its positions, through the line of writes. A component that is added again begins again, with a new epoch.
- **† LG4. A crash.** After a crash no component has an object: every node of the graph is Pending, is built again, and starts if it is to run. The data is as `disk` has it, and each new object goes on from there (LG2). A component whose beginning `disk` does not have begins again, with the same epoch. No operation in progress, no failure on record, no count of retries and no way in which a change stops components (P5) outlives the crash. A component that has its place on `disk` keeps it. One that has none waits until each of its senders is built again (G10).
- **† LG5. The definition is not on the line of writes.** Which components are in the graph, which are to run and each switch as the user set it are kept by the configuration store at once. A crash takes none of that back.
- **† LG6. A reader in error, in a logged graph.** G9 holds. The end of the error goes onto the line of writes (A14). The error is a part of the data of the component: a new object does not end it, a removal does, and after a crash it is as `disk` has it. The failure on record does not outlive the object or the crash, so the graph fails the component again when it is Running again.

A change of a host while data flows is `unit_flow.qnt`: the changes of section 11 with the memory graph.

- **† UF1. The flow follows the states**, as G1, G4, G5 and G10. A `stop` with `StopMode::Drain` is the drain of the flow, and a component without an object has no position.
- **† UF2. A switch.** When the staged object becomes the object of the node, the component keeps its data or begins again, as it answered for the change (G6). A switch back, when a change is put back, follows the same answer: a component that keeps its data goes on from where the new object stopped, and any other component begins again once more. With either way of stopping (P5), a component that keeps its data processes each record exactly once across the switch and the switch back.
- **† UF3. A staged object takes no part in the flow.** It reads nothing and sends nothing before the switch. A sender that has only a staged object has no object yet (G10).
- **† UF4. An update on the same object changes nothing in the flow.** The component goes on from where it was.
- **† UF5. A reader in error, at a change.** The graph fails it as under G9. A component that a change stopped for a switch can lose its place meanwhile. The error ends when the component begins again with a new object. A new object that keeps the data keeps the error too.
- **† UF6. A removal.** What is removed with drain-then-stop finishes from the senders to the readers (P5). Each of them, and each reader that stays, gets all that the one before it sent, apart from the losses that G5 names. No other part of the change, and no later change, takes anything of that away: as long as a component works for the removal, no exchange of it or of a component before it begins, the graph takes no new object of one before it, none is added before it, and none before it restarts completely. An exchange that has begun goes on, and a component after it finishes only when the new object works or has failed. (Claude's reading, for the owner's review.)

## 11. DrasiLib as a unit

How a host changes a graph is on a page of its own, `drasilib-as-a-unit.md`: a change is a definition, it is best effort or all-or-nothing, and there are snapshots. Its two models are `drasilib_unit.qnt` and `unit_change.qnt`. The owner agreed the rules on that page on 2026-12-20, added rules 58 to 61 on 2026-12-29, and accepted the two models on 2026-12-29. Rule 15 of that page has two orders. In which order components are built is what the code does today, and the design needs no such order between a producer and its subscriber (P4). In which order the components finish that a change removes is a part of the design (P5).

The four rules of 2026-12-29, in short:

- The preparation of an all-or-nothing change is isolated from the running graph. Nothing of the change reaches the graph before DrasiLib applies it. A component that is not built yet is built from the settings from before the change.
- A change that adds a component whose sender is absent has ended as applied when the component is built. The component is Blocked and waits.
- A damaged object is kept at a switch like any other. After a put-back it comes back, and the component is Failed as before the change. The object is never started again (P3).
- A component is asked what gets lost by a planned change, and it keeps its data when it answers that it can (G6, UF2).

## 12. Rules that the models do not check

- **C1, A10.** These are how the models are built: components, ports and connections, and a provider that is not one of them. There is nothing to check.
- **C3, C4, C7.** These are about what a record holds, and the models have no contents. A send that is refused under C3 ends as a failed step with nothing of it kept, and the models have that.
- **C9.** The models have the port, the epoch and the sequence number of a record, and not the chain.
- **C10.** The models have no delayed work.
- **F3, L5.** These are about calls, not about the flow.

Some parts of rules that do have checks are also not checked:

- B2: the order of the streams of a load, and their Source Times. In the models a load is two steps: the component gets its streams, and later it has pulled all of them.
- S1: in the models the notice reaches a reader in the same step in which its sender ceased. So at the moment a reader begins to wait it has read nothing that it must give back. The giving back is checked for a stop, a failure and a lost place. A reader whose sender is normal again before the reader has finished the earlier records goes on without a wait: the wait would end at once.
- S4 and S7: the models have no speeds, so the number of records a second is not in them. They have the position of each reader and what it is doing. In them the graph calls a reader slow when it processes and has not processed the oldest record of a full buffer.
- S8 and S9: in `mcg.qnt` and `lcg.qnt` a component that checks before a push makes its buffer one record larger each time the push would take a place. What else a component does with the check is its own logic. In the three joins a buffer keeps the size of its definition.
- G1 to G10: `graph_flow.qnt` joins the states with the memory graph. `graph_flow_logged.qnt` joins them with the logged graph and a crash, and `unit_flow.qnt` joins a change of a host with the memory graph. `rules.py` reads the checks of `graph_flow.qnt` only: the checks of the two other joins name their rules (LG1 to LG6, UF1 to UF6) in the same way, and `check.py` runs them. No model joins a change of a host with the logged graph.
- G6: the question to the component is not a step of a model. In `unit_flow.qnt` an example says which components keep their data. `graph_flow.qnt` has no planned change, so every new object begins again there.
- G9 in `unit_flow.qnt`: that model has no start request of a host, so no start request ends an error there.
- G4: a pause for an update in place ends the processing at once in the model. It has no drain there. A `stop` of a component that is paused has one.
- G5: a sender that leaves and only waits still holds its readers. No example shows that, because it needs more components than the checker can do in a useful time. And for the single rule and for a drain the checks of `mcg.qnt` and `lcg.qnt` ask the model itself which senders hold a reader (`afterANoticeOnlyEarlierRecordsAreProcessed`, `aComponentWaitsOnlyAfterItProcessedWhatWasLoggedBefore`, `aDrainProcessesAllThatWasLoggedBeforeItWasAsked`), so they cannot find a wrong answer to that question. The checks of the joins ask the states of the components.
- V2: that the list of what needs fixing is the same function as the check of a change is how the model is built. What is checked is that the list names every component that waits, and no other.
- K2 and T2: why a connection does not fit is checked in `graph_topology.qnt`. In `component_state.qnt` and `graph_flow.qnt` a connection that does not fit is given.

## 13. Where the owner's words are

The numbers are the lines of Part 1 of `decisions.md`.

| Rule | Lines |
|---|---|
| P1 | 35 |
| P2 | 106 |
| P3 | 95, 106 |
| P4 | 33, 77 |
| P5 | 34, 77, 109 |
| P9 | 107, 111 |
| P13 | 107 |
| W3 | 35, 77 |
| C1 | 14, 63 |
| C2 | 11, 13, 18, 20, 60 |
| C3 | 19, 63, 64, 65, 66 |
| C4 | 63 |
| C5 | 27, 28, 54, 55, 56, 57, 63, 105 |
| C6 | 21, 63, 66 |
| C7 | 41, 63 |
| C8 | 64 |
| C9 | 22, 42 |
| C10 | 47, 52, 53 |
| S1, S2 | 68 |
| S3 | 10, 82, 83, 84 |
| S4 | 9, 88, 90 |
| S5 | 48, 72, 82 |
| S6 | 76 |
| S7 | 85, 90 |
| S8 | 86, 89 |
| S9 | 87 |
| B1, B2 | 69 |
| B3 | 6, 69 |
| B4 | 70 |
| B5 | 69, 84 |
| B6 | 30, 63 |
| B7 | 73 |
| F1 | 1, 2, 3 |
| F2 | 2, 4 |
| F3 | 12 |
| M1 | 24, 38, 39, 40, 41, 93 |
| L1 | 59 |
| L2 | 25, 61 |
| L3 | 26 |
| L4 | 59 |
| L5 | 62 |
| L6 | 91 |
| G1 | 1, 2, 3, 76 |
| G2 | 77 |
| G3 | 1, 2, 3 |
| G4 | 109 |
| G5 | 34, 98, 109 |
| G6 | 96, 97 |
| G9 | 82, 100 |
| G10 | 104 |

The other rules of sections 1 to 3 are the owner's decisions of 2026-12-19 to 2026-12-21, which were made before that file began. The accepted models `component_state.qnt`, `graph_topology.qnt` and `dependency_wait.qnt` hold them. G4 and G5 are Claude's (†); what they say of the two ways of a change is line 109, and line 98 is the loss of a reader that waits for another sender. The other losses of G5, and what G4 says of a component that is paused or switched off, are Claude's reading: they are on the list of rule 62 of `drasilib-as-a-unit.md`. G7 applies P13 and D1 to the flow, and G8 is what `graph_flow.qnt` shows for a cycle. The rules LG1 to LG6 and UF1 to UF6 are Claude's (†); UF2 follows line 96, LG6 and UF5 follow line 100, and UF6 follows line 109.

Lines of Part 1 that are not rules, and are not on this page: 5, 15 to 17, 31, 32, 36, 49 to 51 and 58. Every other line of Part 1 is in the table, or is marked in Part 1 as replaced by a line that is.

Lines 74, 75, 78 to 80 and 99 of Part 1 say which models are in the set and which are accepted, and line 81 says how the models are validated. They are not rules of the design, so they are not in the table. Lines 92, 94 and 95 are rules of DrasiLib as a unit: they are rules 58 to 60 of `drasilib-as-a-unit.md`, and line 96 is rule 61 there as well as G6. Line 109 is rule 62 there as well as P5, line 110 is rule 21 there, and line 111 is rules 3 and 13 there and P9.
