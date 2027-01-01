# Data flow design: what is decided

This file is the one list of design decisions for the data flow of the Computation Graph.

- Part 1 holds the owner's decisions, in his words. Only the owner's words change it.
- Part 2 holds what was replaced and must not come back.
- Part 3 holds what Claude added. The owner did not decide any of it on its own. What is in a model is accepted with that model (lines 74 and 99).
- Part 4 says where the rules for working with this file are.
- Part 5 holds the open issues, and what Claude took as following from Part 1.

The current design, whole and without history, is on one page: `computation-graph.md`. It holds the rules of the plumbing, of the data flow and of the two together. Read that page for what the design is. Read this file for the owner's words, their dates, and what was replaced. The table at the end of the page says which lines of Part 1 each rule comes from.

The models in `lib/spec`, the folder above this one, hold that design, and no other model is in that folder. All ten are accepted and are the rule: three for the plumbing (the owner's decisions of 2026-12-19 to 2026-12-21, changed by line 77), two for the data flow (line 74), and since 2026-12-29 the three that join the plumbing or a host's change with the flow and the two of DrasiLib as a unit (line 99). No code follows the data flow yet.

The example used everywhere: `orders` is a source. `big-orders` and `rush-orders` are queries that read `orders`. `audit` is another reader of `orders`. `email` is a reaction. `disk` is the store. `left` and `right` are two sources that feed `joined`.

Two names, the owner's (line 40): the **mcg** is the memory-based computation graph, and the **lcg** is the logged computation graph. They are two separate designs (line 38). A component is usable in both (line 39).

Dates are the owner's local dates. Quotes are his, copied from the session record, with his typing as it was.

Some lines name working files of the time: scratch models and their runs (`validation/`, `fresh-approach/`), older drafts (`mcg-lcg/replaced-2026-12-28/`) and the archive of replaced models (`archived-models-2026-12-28/`). They are not in this repository. The result pages of the scratch runs are, in `../background/scratch-results/`.

## Part 1. The owner's decisions

### Plumbing and flow

1. Plumbing and data flow are separate. Creating, configuring and connecting a component is plumbing. Whether data flows is a separate switch. (2026-12-21)
   > "I like the idea of a clear separation between the plumbing and the data flow and think we should update the models to handle this."

2. Data flows only through a component that is Running. Start and stop set the flow on or off at any time, and take effect once the component is Running. Drain-then-stop is the third command. (2026-12-21)
   > "only when a component is in a 'running' state can data flow. data flow through a component is controlled by start/stop/drain-then-stop commands. start and stop can be called at any time and will set the components dataflow to either on or off, but it will not have an effect until the component is running."

3. The graph sets the switch and the pipes carry the flow. A port is open when its component is Running and its flow is on. (2026-12-21)
   > "A component's ports are open when the component is running and its data flow is on, otherwise the port is closed. ... This means the graph just needs to start/stop a component's data flow, but it leaves the flow of data to the pipes."

4. A reader can stop taking new data while the sender goes on, and a reader can ask to close after the last record now waiting for it. That is drain and stop. (2026-12-21)
   > "If R sets Pr=closed, it immediately stops receiving new data, but S can still push data into P because Ps is unaffected."
   > "R can ask P to set Pr=closed after the last message currently in its buffer. ... This is how drain and stop is implemented."

5. His thinking, not confirmed: quiescing belongs to the flow, not to the plumbing. (2026-12-21)
   > "I wonder if quiescing and quiesed are actually part of the data flow model, not the plumbing model. In which case the drain-then-stop would achieve this in the data flow model"

6. A component does not send to a reader that is not ready. (2026-12-21)
   > "i think it is wrong for a component to start streaming out content down a port/pipe to a component that is not ready and just expecting the pipe to handle it."

### One slow or broken reader

7. REPLACED by 68 on 2026-12-28: there is one rule and no setting. CHANGED by 44 and 45 on 2026-12-26. This line is no longer the default. By default the producer waits for a slow reader and the others are slowed. What this line says is now the other choice of the producer's setting. As first written: One reader with a problem never stops the others. `orders` goes on sending to `big-orders` when `audit` cannot take a change. (2026-12-21)
   > "It is totally unacceptable to stop sending data to potentially many functioning components purely because 1 has issues."

8. REPLACED by 68 on 2026-12-28: a reader whose position falls off a buffer restarts completely. Claude's reading of the single rule: the choice to carry on with a gap is gone. A reader that missed changes is marked incomplete. When it starts again it sees this at once. It then loads again from the start, or, if it does not care about the gap, carries on. (2026-12-21; since 44 this is the reader that a producer leaves behind, which "will fail and restart")
   > "it should be able to mark that pipe as tainted/stale/incomplete or some such adjective. this would allow R to see immediately that it never be able to get all the data that it needs from the pipe even if it starts again. So R, starts again it will know not to process the changes in the pipe and to simply throw them away and bootstrap afresh. Also, if R dosnt care about missing some data, it can open is port and just continue to process the data."

9. FOLDED INTO 88 on 2026-12-29: the graph has logic of its own that identifies a slow reader. What stays: an operator can give a slow reader a source of its own. As first written: A reader that is always slower than its sender is not solved by ports and pipes. It is logged, so that an operator can give it a source of its own. (2026-12-21, 2026-12-23)
   > "a reciever that is always slower than the sender is going to fail repeatedly ... So lets not try to solve it with the ports and pipes. what we should do is ensure the normal case is optimal, and that is to ensure a slower receiver doesnt constantly affect other recievers. if this is happening, we must ensure it is logged, because the operators may want to create a second source to connect the slower receivers to."
   > "readers that are shown to be slow, should be connected to their own instance of a souerce instead of configured to share one."

10. When a reader with several inputs stops because it missed changes on one input, each of its other inputs shows that the reader stopped and which input caused it. (2026-12-24, his "Yes, correct it" to this answer)

### How a component hands over a change

11. One form of hand-over: push. `next` leaves the Source contract. (2026-12-22)
    > "one form, push. remove next from the source contract"

12. No retry at a port. A push to a closed port returns an error that says why, and the source decides what to do. (2026-12-22; CHANGED for a full log by 43 to 45 on 2026-12-26: there the producer waits, or leaves the slow reader behind, by its setting)
    > "So I am thinking no retries. When a source tries to push a new change, if the port is closed, the error back to the source explains why. Then it is down to the source what to do. ... Better that it be simple and clear what is going on."

13. Zero copy. A change is stored once and every reader refers to it. (2026-12-22)
    > "my desire to have a zero copy policy for changes flowing through the system. The original change must live somewhere that can reliably be referenced by all downstream receivers."

14. The same model holds between any two components, not only between a source and its readers. (2026-12-23)
    > "whatever model we put in should be the same between any producer and consumer components in the computation graph, not just sources and their subscribers."

15. Ports and pipes exist to make a component author's work easier. (2026-12-23)
    > "ports and pipes where meant to provide things like persistence, buffering, transactional support so that a person defining a graph of components could connect together available components and pipes"

### Three limits

16. Everything is in one process on one machine. The network matters only at the edge. (2026-12-23)
    > "we know that our components are all in the same process on a single machine. this means we dont need to worry about the network delay or loss internally between components, only at the edge."

17. Talking to the outside system is the component's job, not the graph's. (2026-12-23)
    > "the communication with an external system/sourece is not our responsibility, our boundary is to run the component so it can do its thing and provide a way for it to make its next change available (push or pull) to its readers."

### The log of a port

18. Each out port has a name, a schema and its own append-only log. A component calls one push function. Each reader has its position in the log and goes at its own pace. A port that carries different data has a different log. (2026-12-23)
    > "the push call appends the raw change as provided by the component in an append only log that has a size equal to the largest requirement of all readers. all subscribed readers have their position tracked in this single shared log."
    > "if the ports provide different data, then that does not use a single shared log for a component, we are back to needing a log per port"
    > "this seems like the postgres WAL model you showed, but with a WAL per port."

19. A port has one schema, and that is what each reader of the port gets. Readers cannot ask for different formats. The component pushes the raw change. The record in the port's schema is made on demand, when the first reader takes it, and is cached beside the original for the other readers of the port. (2026-12-23; corrected by the owner on 2026-12-28. Until then this line said that a reader gets a record "in the format it asked for". That was Claude's wrong reading of the second quote.)
    > "on a component, each 'out' port has a name and a schema / codec associated with it that defines the shape of data the readers subscribed to that port get."
    > "when the reader asks for the next record from a subscription/pipe it is converted on demand to the format/schema required and if that out port has multiple subscribers, it gets cached against that original change record"
    > "readers can ask for different formats, the port has a schema and that is what each reader gets." and then, to correct the second word: "cant" (2026-12-28)

20. A record leaves the log when every reader is past it. (2026-12-23) (Confirmed for every log, the log of a source too, by 60 on 2026-12-26.)
    > "once all readers are passed a given source change event, it is dropped along with any cached representations."

### Names and records

21. One record in gives zero or one record out. Several data changes from one cause travel as one record. (2026-12-24)
    > "every change that is passed downstream to a reader has the potential to generate zero or one change record out of the reader. the single inbound change can cause multiple data set changes, but they will all be grouped together in a single change record"

22. Every component has an id. Every record a component outputs has a unique sequence number. A record's name is the chain back to the source change. (2026-12-24, 2026-12-26)
    > "every component has an id, and every record output by the component will have a unique sequence number. so orders outputs: orders.7 which is used by big-orders and rush-orders. ... the record names would be orders.7.big-orders.7 and orders.7.rush-orders.7"

42. The id of a record is a sequence of tuples, one for each record in its chain: the component, the port, the epoch number and the sequence number. The port is in the id because a component can read two ports of the same component. (2026-12-26; this makes 22 more exact)
    > "And the port will need to be part of a record name in case a component reads from 2 ports on the some source component. so a record id would be a sequence of (component-id, port-id, epoc-num, seq-num) tuples"

23. CHANGED by 60 on 2026-12-26. The chain is not what decides when a source drops a change; each log looks only at its own readers (20, 60). What stays from this line: a record carries the whole chain of ids back to the source change (22, 42). The line as it was: The chain tells which source data is no longer needed. (2026-12-24)
    > "it is easy to keep the entire chain of ids that caused a final reaction to do something all the way back to the original source change. this means we have a reliable way of knowing based on what has been processed by its final component which source cache data is no longer needed. The data cache itself becomes a large graph structure."

### Storage

24. One choice for the whole graph, not one for each component. The choice is memory (the mcg) or logged (the lcg). In the mcg the graph does not log the data that flows. (2026-12-24; made more exact by 41 on 2026-12-26: state stores stay available to components in the mcg, so the words "nothing gets stored by the graph infrastructure" below now mean the data that flows)
    > "its all in memory, nothing gets stored by the graph infrastructure; the only way to store something is if someone implements their own component and does the storage themselves."
    > "we are not dealing with different components with different levels of volatility and state retention ... In the worst cases, we can always fall back to a botstrap."
    > "If memory is chosen, then all components are memory"

25. In a logged graph the middle has one setting: how far it may run ahead of the store. Zero means every hand-over is stored first. (2026-12-24, his "One setting") (How the writes reach the store: line 59. What the number counts: line 61.)
    > "we would always be able to repair the tail from the logged sources."

26. In a logged graph the two edges wait for the store. A source that gets its changes pushed answers "accepted" only when the change is stored. A reaction is given a change only when the store has it. (2026-12-24, his "Edges wait")

Added on 2026-12-26:

38. The memory graph and the logged graph are designed as two separate designs. (2026-12-26, decided: "yes, split them")
    > "what might make this easier is to completely split the design of the memory based computation graph and the logged computation graph. this would make the two designs cleaner, simpler, and smaller with less exceptions."

39. A component is usable in both. The split is about what the graph infrastructure provides to components. (2026-12-26)
    > "yes components must be useable in both systems, the split is about what the graph infrastructure seamlessly provides the components."

40. The memory-based design is called the mcg. The logged design is called the lcg. (2026-12-26)
    > "moving forward lets refer to the memory based model as the mcg and the logged one the lcg."

41. A component in the mcg can still use a persisted state store. Only the logging of data differs between the mcg and the lcg. (2026-12-26)
    > "components in the mcg still have access to persisted state stores if they want to use them, it is just the data logging that is different."

### Several inputs

27. FOLDED INTO 63 on 2026-12-28: the join with its window is a part of every component, not a component in front of it. Every component with several inputs gets a time-ordering merge in front of it. The graph puts it there. It has a window for senders that lag. (2026-12-24) (Widened by 55 on 2026-12-26.)
    > "every component that has multiple inputs actually has a component put in front of it like the time ordering queue component. This provides time based sorting of multiple senders and has configurable window that should be waited to accomodate lagging senders. ... The construction of the graph should put this in place automatically when a component has multiple sources."

28. A change that arrives after its place in the time order has passed is delivered on the same stream, marked late, and counted. (2026-12-24, his "Deliver, marked late")

### Starting data

29. FOLDED INTO 69 on 2026-12-28. New in 69: the reader pulls. A bootstrap provider gives the reader the same reading experience as a source. It does one job, is not shared and does not live long. All providers of a reader are ready before the reader processes any of them. (2026-12-24)
    > "A bootstrap provider must be able to give the reader the same reading experience that the subscribed sources provide. ... bootstrap providers are not shared or intended to be long lived. they are intended to do the one job of fetching the initializing data ... all boostrap providers need to be ready before the component starts to process any of them"

30. When one input of a reader must load again, the reader throws away all of its state and loads again from all of its inputs. (2026-12-24, his "Yes, i agree with answer A")

31. A bootstrap provider stays a component for now. A provider as a resource is a later step. (2026-12-21, his "Keep for now")

Added on 2026-12-26, as a correction of Claude's A7:

37. FOLDED INTO 69 on 2026-12-28, which says how each of the three works. How a reader gets its starting data is the user's choice of three. By default it bootstraps from its sources. The user can configure it not to bootstrap. The user can configure it to use a bootstrap provider that the user names. (2026-12-26)
    > "The reader could be configured by the user to not bootstrap, or by default it will bootstrap from its sources, or the user may optionally configure it to use a specific boostrap provider."

### Earlier decisions that the data flow rests on

32. Components relate only through their connections. No setting names another component. (2026-12-21)
33. A subscriber is not a dependency. (2026-12-19, answer 6)
34. CHANGED by 109 on 2026-12-31: what its dependants finish depends on the request, and with drain-then-stop the removed component finishes first. What stays: any component can be removed, and its dependants are then Blocked. As first written: Any component can be removed. Its dependants finish what they can and are then Blocked. (2026-12-19, answer 9)
35. Pending means the component cannot be built. Blocked means it is built but cannot be connected or started. (2026-12-21)
36. Order of work: the model first, then the call site agreed, then the code. Nothing is accepted without the owner's word.

### Answers of 2026-12-26 to three open issues ("Major changes...")

43. FOLDED INTO 68 on 2026-12-28 (the component "waits"). A full log with a single reader: the producer waits until it can push. (2026-12-26)
    > "if there is a single reader, the producer waits until it can push"

44. REPLACED by 68 on 2026-12-28: the component waits. Claude's reading of the single rule: the setting to leave the slow reader behind is gone. A full log with several readers, one of them slow: the producer has a setting. By default it waits for the slow reader, which slows all the others. The other choice is to leave the slow reader behind; that reader then fails and restarts. (2026-12-26)
    > "if there are multiple readers and 1 of them is slow a producer should be configurable to either wait for the slow reader (default slowing down all others) or to leave the slow reader behind in which case it will fail and restart."

45. FOLDED INTO 68 on 2026-12-28. What stays: the user can give a slow reader a source of its own (9). By default a slow reader on one port holds back every port and every reader of that producer. This is the safe starting position. The user can give the slow reader a source of its own. (2026-12-26)
    > "because the records being pushed into each port are what has just been processed, a slow reader on 1 port will by default cascade to all ports and readers. This is not good, but is the default safe/start position. The user can configure the slow reader to its own source if needed."

46. REPLACED by 68 on 2026-12-28: every component follows the single rule. Claude's reading of the single rule: the setting to keep going is gone. A stopped producer: a component has a setting. By default it stops when a producer of it is stopped. The other choice is to keep going. (2026-12-26)
    > "Add a configuration to a component to either stop when a producer is stopped (default) or to keep going. I am thinking in a multi input component, keeping going processing only some of the sources is probably not desirable."

47. A record made because time passed: the mechanism that delays or replays a record is a component, and it is an input to the component that asks for the replay. (2026-12-26; made more exact by 52)
    > "The mechanism used to delay / replay a record is a component that is an input to the component that ask for the replay."

48. FOLDED INTO 68 on 2026-12-28, as its second kept sentence. What a failed reader keeps when it comes back is now line 72. A reader that is stopped or failed does not hold its producer. The producer goes on. The reader loads again when it starts, if the log has moved past its place. Only a reader that is running and slow makes the producer wait. (2026-12-26)
    > "A, it does not" (his answer to the choice: A. `orders` does not wait for a stopped or failed `audit`; B. `orders` waits for it like for a slow reader)

### The query component (2026-12-26)

49. One component processes Continuous Queries: `drasi.continuous-model/query`. There may be several ways to describe a query; all of them create this one component. (2026-12-26)
    > "I am so tired of finding functionality that "depends on how the query is declared" there should only be one way to declare a query."
    > "drasi.continuous-model/query should be the only component created in the computation graph that processes continuous queries, even if there are multiple ways to describe/define this."

50. His thinking, not confirmed: what today's "query form" builds around the query is close to what is wanted: the helper source for delayed work (line 47) and the ranked queue as the time-ordering component for several inputs (line 27). He is not sure about the settings field that only the host reads. (2026-12-26)
    > "it sounds like the 'query form' is close to what we want with the helper source for delayed work and the ranked queue (which would be the time ordering multi source component), but not suee about the setting sfiled that 'only the host needs'"

52. His thinking, with a condition: the delay or callback capability that the `true*` functions of a query use must write to the same transactional store as the query component. So it is an integral part of that component and not a completely separate component. It delivers its records to the query through a port. (2026-12-26) This makes line 47 more exact.
    > "the delay/callback capability used for the true* function in queries needs to write to the same transactional store as the query component, so it needs to be an integral part of that component (i think). So if this is true it will not be a cmpletely separae component, but it should deliver its records through a port to the query."

    Claude checked the condition in the code on 2026-12-26 and it holds: the query's queue of delayed work is the same store object as its state, and a request is written, and can be withdrawn, in the same write as the state. The accepted model of a process restart says the same: one write for the state, the position and the output.

53. The delay part of line 52 sends a due notice through the port: a small record that says an entry is due. The entry itself stays in the query's store until the query handles it. (2026-12-26)
    > "A due notice" (his answer to the choice: A. a small record that says "the entry for order 7 is due", and the entry stays in the store of `big-orders` until the query handles it; B. the delayed record itself, which is then in two places for a time)

54. FOLDED INTO 63 on 2026-12-28: the join with its window is a part of every component, not a component in front of it. His thinking: the time ordering of line 27 is done by the join of several sources or ports with time reordering that is already defined. It becomes an internal DrasiLib component that is used automatically where it is needed. It is not an external plugin. (2026-12-26)
    > "for time ordering, i think we will have to bring the multi source/port join with time reordering etc that we have defined to be an internal DrasiLib compoennt that gets used automatically where it is needed. Not a plugin that is external."

    Read in the code on 2026-12-26: that component (`drasi.continuous-model/source-time-merge`) is already inside drasi-lib and is one of its built-in kinds, not a plugin. Nothing adds it by itself: it exists only where a definition names it.

55. FOLDED INTO 63 on 2026-12-28: the join with its window is a part of every component, not a component in front of it. The merge of line 54 is used in front of queries. His thinking ("probably"): it is put in front of all components, for consistency. (2026-12-26) This widens line 27, which says "every component with several inputs".
    > "then we use that in front of queries..\nin fact, we should probably put it in front of all components, just for consistency"

56. FOLDED INTO 63 on 2026-12-28: the join with its window is a part of every component, not a component in front of it. His description of the merge, in a question: it takes several inputs and reorders records that are out of time order, within a window of time that can be set. (2026-12-26)
    > "as part of the model building we discussed a component that would take multiple inputs, reorder out of time records within a certain configurable window of time. is that the same as the existing drasi.continuous-model/source-time-merge component or somethign else?"

    Claude's answer, from the code read on 2026-12-26: the same purpose, and the existing component is the code's form of it (added on 2026-10-10, before the model work). It is not the same in five ways: it is placed only where a definition names it; it takes only changes ordered by the time of the source change, and refuses query results and due notices; it also reorders the changes of one sender; it has three waiting settings (reorder window, longest wait, idle time-out) and two limits (count and bytes held); by default it stops on a late change.

57. The merge keeps the order of one sender. The window is only for another sender that lags. With one input a change passes straight on. (2026-12-26)
    > "Keep sender order" (his answer to the choice, with `orders` sending order 7 stamped 10:00:05 and then order 8 stamped 10:00:02: A. the merge keeps the order of one sender, `big-orders` gets 7 then 8, the window is only for another sender that lags, and with one input a change passes straight on; B. the merge reorders one sender's changes too, `big-orders` gets 8 then 7, and every change waits up to the window even with one input)

58. The two open points 10 and 12 (the settings field that only the host reads; how the merge treats a query's delay part as a sender) are left as they are for now. (2026-12-26) Claude does not raise them again until the owner does.
    > "Just leave those 2 things as they are for now."

### The logged graph: what reaches the store (2026-12-26)

59. In a logged graph there is one line of writes. Each step of a component goes to `disk` whole: its state, its place in the log it reads, and its result, together. Steps reach `disk` in the order they happened. After a crash `disk` holds an earlier moment of the whole graph, never a half; each component goes on from there and takes the missing changes from the logs again. (2026-12-26)
    > "One line of writes" (his answer to the choice, with `big-orders` handling order 7 and the process dying: A. one line of writes, each step goes to `disk` whole, state, place and result together, steps reach `disk` in the order they happened, after a crash `disk` holds an earlier moment of the whole graph, never a half; B. each component writes for itself, after a crash the pieces may not fit, and a component whose pieces do not fit loads its starting data again)

60. Each log looks only at its own readers. A change leaves the log of a source when every reader of that log is past it, as in line 20. The source does not keep it until the end of the chain is done with it. `email` is stopped for a day; `big-orders` and `audit` have handled order 7; order 7 leaves the log of `orders`, and the result `orders.7.big-orders.7` waits in the log of `big-orders`. (2026-12-26)
    > "Each log, own readers" (his answer to the choice: A. each log looks only at its own readers, his statement of 23 December, order 7 leaves the log of `orders` now and the waiting result is kept in the log of `big-orders`; B. a source keeps a change until the end of the chain is done with it, his statement of 24 December, `orders` keeps order 7 until `email` has handled the result)

61. The number of line 25 counts steps. With the number at 100, `disk` may be up to 100 steps behind the graph; at 101 the middle waits for `disk`. (2026-12-26)
    > "Steps" (his answer to the choice, with the number at 100: A. steps, `disk` may be up to 100 steps behind the graph and at 101 the middle waits for `disk`; B. time, `disk` may be up to 100 milliseconds behind)

62. A logged graph refuses a component that the host hands over as an object. A logged graph takes components only by definition. Objects are for the memory graph. (2026-12-26)
    > "Refuse it" (his answer to the choice, with the host handing over `audit` as an object it built itself in a logged graph: A. refused in a logged graph, a logged graph takes components only by definition, objects are only for the memory graph; B. allowed, and the host hands the object over again under the same name after a restart)

51. There is a code change plan, started now, for the code changes that the final model brings. It includes the clean-up of the query: the several paths that create or define a query, the separate query type in the unit tests, and the host settings. (2026-12-26) The plan is now `../overhaul/plan.md` (line 101).
    > "based on the final model, there will be code changes to make, I want you to start the code change plan and include these issues about cleaning up all the variosu query creation/defintions paths, the separate query type in the unit tests and the host settings"

### A fresh approach to how components work (2026-12-28)

63. His thinking, as a fresh and clean start for how components work. Sources and reactions are left out for now. Where it differs from an earlier line, the owner says which stands; Claude's reading of the differences is at the end of Part 5 and is not part of this line. (2026-12-28)
    > "I have a sense that we have some kind of overly complex model that results from many layers of interconnected changes that have taken place over time. I want to take a fresh / clean approach to the way components work (ignore sources and reactions for now). Here is what i am thinking:"
    > "components have IN ports and OUT ports"
    > "an IN port subscribes to an OUT port"
    > "an OUT port can have multiple subscribers"
    > "an OUT port optionally describes a schema, but may choose not to"
    > "an IN port optionally describes some data transformation / middleware chain for pre-processing inbound changes, but doesnt have to."
    > "part of the system provided functionality that is a part of components is the reordering/joining with re-ordering window. This is not  a separate component but a something that takes the next record from across each of its in ports and puts it in a unified buffer for that component. THe component processes strictly from this internal unified buffer."
    > "the component may use state store and index store, or maybe completely stateless"
    > "the component outputs to each of its out ports using its own logic"
    > "the logic about when a component stops processing data needs to change. If a component stops/fails, the graph will communicate this to all IN ports connected to its OUT ports. This will identify the actual/clock time when the failure occurred. a component whose IN port gets notification that its sender has failed will continue to process events it has queed internally that came before that clock time then it will stop processing data and communicate out to all its subscribers that it has done this. It will also stop processing other inbound events. In fact it will reset its position in its source port buffers and it will dump all data that it has read into its internal buffer. only when all of its inbound ports indicate normal operation will it start working again. this model of processing up to the time when a source stops will cause already available data to drasin properly and it will also cascade through the system. If while the component is not processign its buffer pinter falls off the buffer, the buffer will be invalidated and the component will know it needs to restart completely."

64. Two names for time. "Source Time" is the time in a change. "Graph Time" is the current time. Graph Time decides which records a component processes before it stops (63). An OUT port also has an optional chain of transforms: the component creates the data it wants sent to each port, and then the transforms are applied. It is an error for a component to send data that does not match the definition of the OUT port. (2026-12-28)
    > "Call the time in a change "Source Time" and the current time "Graph Time".  Graph Time decides which records get processed before the component stops processing more records. And an OUT port should also have an optional chain of transforms. o a component creates the data it wants sent to each port and then the transforms can be applied. It is an error for a component to send data that doesnt match the definition of the out port."

65. A record is checked against the definition of its OUT port after the transforms of that port have run. The definition describes what the readers get. (2026-12-28)
    > "After the transforms" (his answer to the choice, with `big-orders` creating a record for its OUT port, which has a definition and a chain of transforms: after, the definition describes what readers get; before, the definition describes what the component must send, and the transforms can then change it into a shape that the definition does not describe)

66. A malformed record does not go onto the buffer of the OUT port. The component gets an error so that it can act on it. This is synchronous: the component must fail or reformat. It is part of the read->write transaction of the component. (2026-12-28)
    > "correct, the malformed record should not go onto the out port buffer. the component should get an error so it can act on it. this should be synchronous so the component must fail or reformat and it is part of the read->write transaction of the component"

67. REPLACED by 84 on 2026-12-29: a sender never waits for a reader, and a reader that falls off a buffer is in error and is not started again by the graph (82). As first written: A sender that waits at its full buffer for a slow reader is a stopped sender for its other readers, in every way. They get the notice with the Graph Time, finish the earlier records and stop, as in 63. A sender does not wait for a reader that has stopped: it goes on, and that reader restarts completely if its place falls off the buffer, as in 63. (2026-12-28)
    > "what i imagine happening, is the sender 'stops'. this will then send notifications to other readers that it has stopped, they will continue processing earlier (graph time) records and then stop."
    > "if we just have left, right, and joined, and left stops, joined stops processing right when it reaches Graph Time. But when we add audit also on left and left stops providing data, joined behaves differently. There seems little point continuing to process right if left is not providing data and we will certainly end up with a bunch of out of order updates from left when it restarts."
    > "right goes on" (his answer to the choice, with `left` waiting for the slow `audit`, `joined` stopped and the buffer of `right` filling: `right` goes on, which is line 63 as it stands, so `joined` restarts completely only if it falls off the buffer of `right`, and a waiting sender and a stopped sender are the same thing in every way; or `right` waits for `joined`)

68. THE SINGLE RULE for data flow and processing. It is the only rule for what happens when a component stops, fails or waits. The owner gave it because the earlier lines on this subject had become a confused and inconsistent set. (2026-12-28)
    > "your reference to lines 44 and 45 and 67 reinforce my concern that we have a confused and inconsistent set of requirements based on contradictory / changing decisions i have made as i have been working through the design challenges. i am hoping we can have a single rule about data flow/processing and that is:"
    > "when a component stops/fails/waits the graph notifies the components readers stating the Graph Time when the component ceased processing. All notified components will process all available changes that where logged before the Graph Time provided. They will then reset their positions in their input buffers to the position from which they should process and drop their internal buffer. they will then wait. this same behavior will now cascade to their recievers"

    Two sentences that the rule needs to be complete. Both are the owner's words of the same day, kept beside it:
    - When it works again: "only when all of its inbound ports indicate normal operation will it start working again" (from 63).
    - A reader that is waiting does not hold its sender: "right goes on" (from 67), and "If while the component is not processign its buffer pinter falls off the buffer, the buffer will be invalidated and the component will know it needs to restart completely" (from 63).

    Lines 7, 8, 43, 44, 45, 46 and 48 are replaced by this rule or folded into it; each says which. Claude does not give them as reasons any more.

    CHANGED by 82 and 84 on 2026-12-29 in one point, and the rule itself stands. No component waits at a full buffer any more, so "waits" in the rule now means a component that waits for one of its senders under this rule. And a component whose position falls off a buffer does not restart completely by itself: it is in error, and a person starts it (82).

### How a component that is not a source starts (2026-12-28)

69. A component that is not a source can start in three ways. This is the only rule for starting data; lines 29 and 37 are folded into it. (2026-12-28)
    > "Now, I am concerned that your understanding of startup does not match mine. A non-source component can startup in 3 ways:"

    1. No bootstrap, by the user's configuration. It starts empty and processes what its inputs send.
        > "the user configures it to not bootstrap, so it just starts empty and processes changes from its inputs when they are started and sending data."
    2. The default: it bootstraps from its connected inputs. It asks each sender for its current state followed by all changes from that point. The sender provides a stream, and the reader pulls from it; the reader drives it. The reader gets all the streams, puts them through the transforms as if they came through the port, and processes the streams in order. A record of starting data has the Source Time of the real change if the provider can give it, and otherwise Source Time 0, so that a new record always updates it.
        > "by default, it bootstraps from its connected inputs. It asks its senders for their current state followed by all changes from that point. The Source should provide a stream that the reader can pull from. The reader should get all the source streams and then put them through the correct transforms as if they came through the change port, and then it should process the streams in order. But it is pulling in the bootstrap case, not getting things pushed to it. Ideally, the bootstrap provider can configure the change records to reflect the SOurce Time when the change in the actual source happened, or it should use a 0 Source time so that those records always be updated by new records. But this is a pull from a stream that is driven by the bootstrapping component."
    3. A specific bootstrap provider that the user configures. The user is responsible for the data. It is again a stream that the component pulls from. It is not transformed, because it is not from a sender port. Its usual purpose is to prime the component with a known set of items. This bootstrap happens before the component is considered ready to be sent data.
        > "the user can configure a specific bootstrap provider, in which case the user needs to take responsibility for what data gets fed into the component. again this would be a stream that the component pulls from. This would not get transformed because it is not from a sender port. this would usually be done to prime a component with a known/expected set of items so that the results always contained the expected set of things. If using this approach the bootstrap would happen before the component is considered ready to send data to."

70. In the default way of 69, the stream that the reader pulls ends with the current state of the sender. It gives the position in the sender's buffer that matches the state, and the changes from there come the normal way. (2026-12-28)
    > "Ends at the state" (his answer to the choice, with `big-orders` bootstrapping from `orders`: the stream ends with the state and gives the position in the buffer of `orders` that matches the state, and the changes from there come the normal way, so that changes have one path and the single rule applies to them unchanged; or the stream carries the changes too until `big-orders` has caught up, and then it switches to the buffer)

71. REPLACED by 84 on 2026-12-29: a sender never waits for a reader, and that is the same for a reader that still bootstraps. Such a reader keeps its position in the buffer; if it falls off, it is in error like any other reader (82). As first written: A reader that is still bootstrapping in the default way of 69 counts as a reader that is processing. Its sender waits for it at a full buffer. (2026-12-28)
    > "orders waits" (his answer to the choice, with `big-orders` still pulling the state of `orders`, `orders` pushing, and the buffer of `orders` filling with changes that `big-orders` has not taken: `orders` waits, a reader that is bootstrapping counts as a reader that is processing, and a long load then holds `orders` and its other readers; or `orders` goes on, and `big-orders` falls off the buffer and must bootstrap again)

### A failure, and a complete restart (2026-12-28)

72. CHANGED by 82 and 84 on 2026-12-29 in its last sentence: a component that its sender has pushed off the buffer in the meantime is in error like any reader that lost its place, and a person starts it. The rest stands. A component that fails keeps its state and its position. When it comes back it goes on from where it was. It starts again completely only if its sender has pushed it off the buffer in the meantime. (2026-12-28)
    > "A is the correct answer to your question in both case" (his answer to two questions. The first: `big-orders` fails, `orders` goes on, and later `big-orders` comes back; does `big-orders` go on from where it was, or does it start again completely? Choice A: it goes on. It keeps its state and its position. It starts again completely only if `orders` has pushed it off the buffer in the meantime.)

73. When a component restarts completely, it begins its output again, and each of its readers restarts completely too, by its own way. (2026-12-28)
    > The same answer, to the second question: `big-orders` lost its place and restarts completely, and `email` reads `big-orders`; does `email` restart completely too? Choice A: yes. `big-orders` begins its output again, so `email` starts again by its own way.

### The two models are accepted (2026-12-28)

74. The two models, `mcg.qnt` and `lcg.qnt`, are accepted as the design models for the data flow. They are the rule that the code must follow. (2026-12-28)
    > "Accept them" (his answer to the question "Do you accept the two models as the design models for the data flow?", with the choices "Accept them. They become the rule that the code must follow." and "Not yet. They stay drafts." The message that asked it said that the models passed 85 of 85 checks and that 16 of Claude's additions on the rules page were still not decided.)

### Only the current models, and when the rule applies (2026-12-28)

75. The old models of the data flow are gone from the set of models. They are not updated, and they are not kept with a note that they are out of date. They are in an archive folder. The accepted set holds only the current models for the data flow, for startup and for the plumbing. (2026-12-28)
    > "old data flow models need to go, absolutely gone, not just updated, or flagged as out of date. get rid of them to some archive folder. I want ONLY and EXCLUSIVELY the current models for data flow, startup, plumbing to be part of the accepted set of models that we move forward with."

    What was done: nine models left `drasi-core/lib/spec` for the folder `archived-models-2026-12-28/`, which is kept outside this repository. Five were accepted designs: `data_flow`, `starting_state`, `process_restart`, `transaction`, `changing_graph`. Four were models of how today's code moves data: `pipe`, `journal`, `catch_up`, `recovery_chain`. The accepted set is now `component_state`, `graph_topology` and `dependency_wait` for the plumbing, and `mcg` and `lcg` for the data flow and for startup.
76. The single rule of the data flow (68) applies to a component in two cases: the component is not Running, in the words of the plumbing, or it waits because of the rules of the data flow. (2026-12-28)
    > "And for data flow, the logic is in place if the component is not running (in plumbing language) or it is waiting because of the new data flow logic."

    Claude's reading, not his words: this joins the plumbing with the flow. Whatever takes a component out of Running (a stop, a failure, a wait for something that is missing) is a stop for its readers, and they follow the rule. No separate rule is needed for each plumbing state.

### One integrated set of models (2026-12-28)

Claude asked three questions with lettered choices. The owner's answer to each is a letter, so the question and the choice he took are given here as Claude wrote them.

77. When a sender stops, its reader stays Running and waits. No hook is called on the reader, and it goes on by itself when the sender is back. Blocked means only that a part is missing. A reader may reach Running before its sender does. (2026-12-28)
    > Claude's question: "`big-orders` reads `orders`, and `orders` stops. Does `big-orders` stay Running and wait, or does the graph stop it and mark it Blocked?"
    > The choice he took: "A. It stays Running and waits. No hook is called on it, and it goes on by itself when `orders` is back. Blocked then means only that a part is missing, such as a removed `orders` or a missing store. `big-orders` may also reach Running before `orders` does."
    > His answer: "1. A"

    This replaces two rules of the plumbing that were the owner's answers 7 and 8 of 2026-12-19 and were never lines of this file: a stopped input blocks the component that takes input from it, and that component finishes its work and then blocks. Line 34 stands: a sender that is removed leaves its readers Blocked, after they finish what they can. Line 35 stands.

    Claude's reading, not his words. (a) The "missing store" of the choice is loose: a component that was built with a store or a provider that goes away is disposed and waits in Pending, as he settled on 2026-12-21 (35). Blocked is for a sender that is not in the graph and for a connection that does not fit. (b) A sender whose node waits for a change that is not applied yet counts as not in the graph, so that a change that is withdrawn starts and stops nothing.
78. The two models of DrasiLib as a unit, as a host sees it, are part of the set. Claude adjusts them to line 77, and then the owner accepts them. (2026-12-28)
    > Claude's question: "You agreed the rules for how a host changes a graph: a change is a definition, best effort or all-or-nothing, with snapshots. The two models that hold them were never accepted. Are they part of the set?"
    > The choice he took: "A. Yes. I adjust them to your first answer, and then you accept them."
    > His answer: "2. A"
79. The three files that describe how today's code behaves go to the archive too. The folder then holds only the design. (2026-12-28)
    > Claude's question: "Three files in the folder describe how today's code behaves: its lifecycle, its start order and how it applies a change. They are not rules. Do they go to the archive too?"
    > The choice he took: "A. Yes. The folder then holds only the design."
    > His answer: "3.A"
80. The go-ahead for one set of models that is complete, integrated, accurate and up to date. Anything that is not directly part of that set is removed or archived. (2026-12-28)
    > "go ahead. I want a complete set of integrated and accurate an dup to date models. anything not directly part of that needs to be removed/archived."

    What the go-ahead covers, as Claude asked it: "change the three accepted plumbing models to match your data flow rules, write the model that has plumbing and flow together, and extend the rules page to cover both".

81. The models are validated before any code follows them. Steps 2 to 7 of Claude's list come first: the known defects are replayed, the other six models get broken-rule tests, checks are added that things finish, a second author writes checks of his own, bigger graphs are checked, and the two missing joins are written. The models must work correctly when they are joined together. That things finish is really important. The bigger graphs are graphs of the tutorials in the `learning-drasi-server` repository, not random graphs, and they must work as expected. The stories are based on the tutorials too, so that they are real scenarios. (2026-12-28)
    > "i think we need to 2 thru 7 of your original list first. In particular, i want to make sure the models work correctly when joined together. It is really important that we make sure things finish (4) and for bigger graphs (6) dont use random graphs, try to use some of the graphs from the tutorials in learning-drasi-server repo and make sure they work as expected. For the stories, (1) you can base those on the tutorials as well so that they are representative of real scenarios."

    The list he speaks of, as Claude gave it: 1. stories for him to read; 2. replay the defects we already know; 3. broken-rule tests for the other six models; 4. checks that things finish (every drain ends, every wait ends once its cause is fixed, nothing waits without a cause); 5. a second author, who gets only the rules page and writes his own checks; 6. bigger graphs; 7. the two missing joins (the states with the logged graph, and a host's all-or-nothing change while data flows); 8. tests of the code that the models drive. Step 8 is not part of this go-ahead.

### A slow reader is dropped and stays in error (2026-12-29)

82. A slow reader does not hold back its sender, and it does not hold back the other readers of that sender. The sender goes on. The graph finds a component that was dropped off the end of an input buffer, and it leaves that component in an error state that says it was too slow to keep up with its inputs. The graph does not restart it by itself. The readers of the slow component are affected as by any failed component. (2026-12-29)
    > "i have changed my mind about slow components. I agree with A, that a slow audit should not impact left and it certainly shouldnt impact joined. So left should keep going so that joined continues to function correctly. I will go even further. The graph should identify components that got dropped of the end of their input buffers and leave them in an error condition instead of automatically restarting the."

    > "Having a slow component repeatedly failing and restarting is not good for the system. So a slow component when it gets dropped will go into an error state that describes it was too slow to keep up with its inputs. the slow component will not be automatically restarted. If the slow component has downstream readers, they will be affected as normal by the failed slow component."

    "A" is Claude's pick of 2026-12-28 and 2026-12-29 for `joined` while `audit` holds `left` back: `joined` is not stopped by it.

    In the same message he asked for the consequences: "Evaluate the consequence of this change and tell me if it has any negative unforseen consequences." Claude then put three open points to him (Part 5, "The owner's change for slow readers"), and withdrew them after line 83. He took the rule as written on the same day (line 84). With that line the older lines were marked and the rules page was changed. The models do not have the change yet. The older lines that this line touches: 9 (the slow reader is logged; a source of its own), 67 (a sender that waits is a stopped sender; a reader that falls off restarts completely), 68 (the word "waits"), 71 (the sender waits for a reader that loads) and 72 (a component that comes back after its place fell off).

83. The rules for a full buffer and a slow reader are one simple, general behaviour. They are not a list of behaviours, one for each situation. (2026-12-29)
    > "i get a sense that we are spiraling away from a simple general behavior to specific behaviors to cater for each possible situation.  back to where we were. what are the simplest set of rules for handling overflow and slow readers that will work?"

    He said this after Claude had put three open points to him, each with a behaviour for one situation. It is a direction and a question, not a new rule. Claude withdrew the three points and its picks, and answered with the rule of line 82 as written, the same for every reader (Part 5, "The owner's change for slow readers"). His yes to that set is line 84.

### The three rules for a full buffer, and what a sender and the graph can do about a slow reader (2026-12-29)

84. The three-rule set is the rule for a full buffer and a slow reader. (2026-12-29)
    > "i want to take the three-rule set and add the following things to enable real-world mitgation options:"

    The set, as Claude gave it to him the same day and as he took it:
    1. A sender never waits for a reader. At a full buffer the oldest record goes.
    2. A reader that had not taken it has lost its place. It is in error, and the graph never starts it by itself. A person starts it, and it starts completely.
    3. The readers of a component in error wait, by the single rule (68).

    This is line 82, the same for every reader, with no exception. Lines 67 and 71 are replaced by it. Lines 68 and 72 are changed in one point each, and each says where. The four things that he added are lines 85 to 88.

85. A component that is a sender can know, at run time, where each reader is in its buffer and how many records a second the reader processes. (2026-12-29)
    > "a component that is a sender must have the ability to know where each reader is in its buffer and how many records the reader is processing per second. this info needs to be available to the component at runtime so the developer could use it for throttling or some such."

86. A component can make any of its buffers larger or smaller at any time. (2026-12-29)
    > "a component can choose to enlarge or reduce the size of any of its buffers at any point in time"

87. When a sender pushes a record, it can check whether the push will make a reader lose its place. It can then make its buffer larger first. (2026-12-29)
    > "when a sender is pushing a record into a port, it can check if the push will cause a reader to get lost and instead of doing that, it might extend its buffer first"

88. The graph has logic that identifies slow readers. He named two ways: a comparison of the processing rate of a sender with the rates of its readers, and finding the readers whose positions stay toward the end of the buffer. (2026-12-29)
    > "graph would include logic to identify slow readers. this could be done by a comparison of the processing rates of a sender vs its recevers, it could alos be done by identifying readers whos buffer positions generally went stayed toward the end of the buffer"

    This takes the place of the warning that Claude proposed with the set (a reader more than half a buffer behind is logged).

89. When a component makes a buffer smaller than what it holds, the oldest records go, by the same rule as a push at a full buffer. A reader that was not past them has lost its place and is in error. (2026-12-29)
    > "Oldest records go" (his answer to the choice, with the buffer of `left` holding 8 records, `joined` past all 8, `audit` past only the first 2, and `left` setting the size to 4: the same rule as a push, so the 4 oldest records go and `audit` is in error, and `left` can see where `audit` is before it does this; or the reduce is refused while the buffer holds more than the new size, so that a reduce never puts a reader in error)

90. What a sender can know about a reader (85) also says what the reader is doing: it processes, it loads, it waits for another sender, or it is stopped or has failed. The graph's logic for slow readers (88) uses the same, so a reader that only waits is not called slow. (2026-12-29)
    > "Yes, show it" (his answer to the question, with `right` stopped, `joined` waiting, and `joined` and the slow `audit` looking the same to `left`, far behind and zero records a second: does a sender also see what each reader is doing, beside its position and rate? Yes: the sender and the graph's slow-reader logic also see whether a reader processes, loads, waits for another sender, or is stopped or failed, and `joined` is then not called slow; or no, position and rate only)

91. In a logged graph a push or a reduce drops a record only when `disk` has it. A push or a reduce that would drop a record that `disk` does not have waits for `disk`. The wait follows the size of the buffer: a sender can be ahead of `disk` by as many records as its buffer holds, and no more. A sender still never waits for a reader (84). (2026-12-29)
    > "I meant in 2.b, orders can't push 2 records before disk has the first. orders waits until the disk has the first before it processes the second."

    > "Yes, buffer size" (his answer to the question, with `orders` having a buffer of one record, `email` a reaction and `disk` two steps behind: does the wait follow the size of the buffer? Yes: with a buffer of two records `orders` can push two before `disk` has the first, and the third waits; or no: a sender takes no step until `disk` has its last one, whatever the size of its buffer)

    This answers the finding of the model of the logged graph: `orders` pushed two records before `disk` had the first, the first record went at the full buffer, and the reaction `email` was in error for a record that it was never offered. It is rule L6 of the rules page.

### The nine answers to the questions of the validation (2026-12-29)

Claude asked nine questions in `../background/validation-findings.md`, each with the example written out. The owner answered all nine in one message. Where his answer is a letter or a yes, the question and the choice he took are given here as Claude wrote them.

92. While DrasiLib prepares an all-or-nothing change, nothing of the change reaches the running graph. The preparation is isolated from the running graph. A component that is in the graph and is not built yet is a part of the running graph: the graph builds it from the current settings, the ones from before the change. (2026-12-29)
    > Claude's question: "`big-orders` is in the graph and is not built yet. The host sends an all-or-nothing change that gives new settings to `big-orders` and to `rush-orders`. While DrasiLib prepares the change, the graph builds `big-orders`. It has no old object, so it is built with the new settings. It starts, and it fails. DrasiLib then begins to apply the change. [...] Does that failure of `big-orders` put the whole change back?" The choices were: yes, any failure of a component that has the new settings; or no, only a failure after DrasiLib began to apply the change.
    > His answer: "1. The way you describe 1, new settings are leaking into the live graph from the new settings in the all-or-nothing change while the change is still being prepared. This should not happen. the preparations are isolated from the running graph, which in this case includes the big-orders that is yet to be built, which should only happen from the current settings (before the all or nothing change)."

    He took neither choice: the story of the question must not happen. Claude's reading, not his words: `big-orders` is built with its settings from before the change. If it then fails, it failed with its old settings, and such a failure does not put the change back (rule 55 of `drasilib-as-a-unit.md` stands as written). `big-orders` gets the settings of the change with the other components, when DrasiLib applies the change, and a failure after that puts the change back.
93. A graph logs all of its data, or none. A graph with both sorts of query is not in the design. The tutorial step changes: all five queries move to the store, or none. (2026-12-29)
    > Claude's question: "Step 8b of the Getting Started tutorial moves four queries to a durable store and leaves the join in memory, in one request. Your design has one choice for the whole graph: it logs all its data, or none. Is a graph with both sorts of query gone from the design?"
    > The choice he took: "A. Yes. One choice for the whole graph. The tutorial step changes: all five queries move, or none."
    > His answer: "2. A"

    This confirms line 24.
94. An all-or-nothing change that adds a component whose sender is not in the graph has ended as applied when the component is built. The component is Blocked and waits like any component whose sender is absent. The time limit has nothing left to put back. (2026-12-29)
    > Claude's question: "`orders` is not in the graph. An all-or-nothing change adds `big-orders`, which reads `orders`. `big-orders` is built, and it is Blocked. Has that change ended as applied?"
    > The choice he took: "A. Yes. The configuration is in place, and `big-orders` waits like any component whose sender is absent. The time limit has nothing left to put back. The model says this today."
    > His answer: "3. A"

    What still keeps a change open: an object that cannot be built because a part such as a store is absent. Then the bundle cannot be prepared, and the time limit ends the change (rule 33 of `drasilib-as-a-unit.md`).
95. In an all-or-nothing change a damaged object is kept at the switch like any other object. After a put-back the damaged object comes back, and the component is Failed as it was before the change. (2026-12-29)
    > Claude's question: "`big-orders` failed, and the failure damaged its object. An all-or-nothing change gives `big-orders` a new object. Rule 54 keeps the old object until the change ends, and a put-back switches back to it. Rule P3 says that a damaged object is never started again. [...] I changed my model: a damaged object is not kept at the switch. It is disposed. After a put-back `big-orders` gets its previous settings on a new object. Is that what you want?"
    > The choice he took: "B. No. The damaged object comes back, and `big-orders` is Failed as it was before the change."
    > His answer: "4. B"

    Rule P3 stands: the damaged object is never started again. The component is Failed with the object damaged, and a start request of the user replaces the object, as before the change.
96. A component has a standard method through which it is asked what gets lost by a planned change. If the component answers that it can keep its data, it keeps its data. (2026-12-29)
    > Claude's question: "This is the rule that I wrote for the join of a host's change with the data flow. Every exchange of the object of a node makes the component begin again: a switch to a new object, and a switch back. So a put-back gives `big-orders` its previous settings, and `big-orders` then loads again from its inputs. Is that right, or must the kept object go on from where it stopped?"
    > His answer: "5. The components are meant to implement a standard method through which they are asked what gets lost according to a planned change. If the component responds that it can keep its data, it keeps its data"

    This corrects Claude's rule that every exchange of the object makes the component begin again. Claude's reading, not his words: (a) a component that keeps its data goes on from where its old object stopped, as after a stop and a start: the same epoch, its numbers continue (97), and its readers stay as they are; (b) a component that does not keep its data begins again; (c) the answer holds for the whole change, so a put-back of that change follows it too: the kept object goes on from where the new object stopped. DrasiLib has the method today as the assessment of an update (`assess`, with the answers Preserve, Rebootstrap and Reset).
97. A component that is built again and begins again has a new epoch, and its numbers begin again. A component that is simply stopped and started goes on: its numbers continue. (2026-12-29)
    > Claude's question: "The tutorial says that the output sequence numbers of a query go on after it is built again. In the design a component that begins again begins a new epoch, and its numbers begin again inside it. Question: none, unless you want the old behaviour. The design is clear here, and the tutorial text changes."
    > His answer: "6. new epoch and numbers begin again. but if simply stopped and started the numbers continue"
98. When a sender is removed from the graph while its reader waits, a record that the reader had not processed is lost with the sender. That loss is accepted. (2026-12-29)
    > Claude's question: "`left` stops, so `joined` waits. `right` pushes one record and is then removed from the graph. `joined` never processes that record: when it works again, `right` and its buffer are gone. `joined` was told to finish what it could, and it could not, because it waited. Is that loss accepted when a sender is removed while its reader waits?" Claude's pick was yes: the reader of a removed sender becomes Blocked in any case.
    > His answer: "7.  yes"
99. The five models that were not accepted are accepted: the model of the states and the flow in memory together, the same with the logged graph, the model of a host's change with the flow, and the two models of DrasiLib as a unit. With lines 74 and 78 every model in the set is now accepted and is the rule. (2026-12-29)
    > Claude's question: "Five models are not accepted: the join of the states with the flow in memory, the join with the logged graph, the join of a host's change with the flow, and the two models of DrasiLib as a unit. The rules that I added in them are marked as mine in the register. Do you accept them? This can wait until you have answered questions 1, 3 and 4, because each answer changes one of them."
    > His answer: "8. I accept them"

    He answered in the same message as lines 92 to 98 and 100. The models are accepted as those answers change them. The rules that Claude added in them stay marked as Claude's (†) on the rules page, as the additions of the two flow models did after line 74.
100. A reader that lost its place is Failed. The graph fails it when it is Running and in error: the failure is one that the graph does not retry, and the list of what needs fixing names it. A start request of the user ends the error, and the reader then starts completely. A reader that lost its place while it was stopped is Failed first when the user starts it, and a second start request ends the error. (2026-12-29)
    > Claude's question: "The user stops `email`. `orders` goes on and pushes `email` off its buffer. The user starts `email`. [...] When the user starts a reader that lost its place while it was stopped, does that one start request also end the error?"
    > The choice he took: "A. No. The reader is Failed first, and a second start request ends the error. The user always sees the failure and its cause before the reader loads everything again. The price is two start requests in this case."
    > His answer: "9. A"

    The question said that a yes to A or to B also puts the rule on the rules page. It is rule G9 there.

### The overhaul of the code (2026-12-30)

101. DrasiLib's code is overhauled to follow the models and to have one way to do each thing: one way to write a component, one way to declare and control a query, no duplicate component, no outdated duplicate code and no dead code. One primary agent gives the work to subagents. Before any of the plugins is changed, the Computation Graph works with mock and test components, and the API is easy to use. The work watches the speed of the machine and reports a slow machine at once. (2026-12-30) The plan is `../overhaul/plan.md`.
    > "we need to do an overhaul of drasi-lib to bring it fully in line with the new models as well as resolve many of the fucked up things that still exist, like the api design to make component development make sense and be easy, the existence of multiple query controls / creation paths, ensuring we dont have outdated duplicate code, making sure we have consistency and not old dead code left after the updates."
    > "before we start messing with dozens of plugins, i want to make sure we have the computation graph working with mock / test components and to make sure the API is awesoem and easy to use, and that there are not duplicate components or multiple ways to configure queries."
    > "there will be one primary agent that should dispatch subagenets to do work. also built into the instructions must be guidance on observing the ongoing performance of the work on the machine. i do not want a replay of me complaining about performance and being ignored and allowing everything to take 5 times as long to run as it should."

102. In the overhaul, a question that the rules do not settle is decided by the agent from the models and from the owner's rules and answers, and the work goes on. The plugins are not moved before a thorough review that DrasiLib works correctly and that the API and the form of the configuration are right. (2026-12-30) Each such choice is a line of `../overhaul/choices.md`, for his review.
    > "be guided by the model. if there are questions, make the best judgement based on the model and my rules/responses. we need to get the code update going and get drasi-lib functioning as needed as quickly as possible. dont start on the migraiton of all the componenents until we have had a thorough review that DrasiLib is working correctly and the API and config syntax is correct."

103. A stop of the switch is accepted while a component drains. The drain ends at once: the component gives back what it read and has not processed, and its switch is off. (2026-12-30)
    > Claude's question: "Should a stop be accepted while a component drains?" Before it, the facts: two of the joined models refused a stop command for a component that drains, the model of the memory graph accepted it, and the code refused it.
    > The choice he took: "A. Accept the stop. The drain ends at once as an abort, and what was read and not processed is given back." Claude said with it that the two joined models are changed to match the model of the memory graph.
    > His answer: "accept a stop while a component drains"

    It is in rule F2 of the rules page. The two joined models of the flow are changed to it; the code follows.

104. A component that does not load its starting data from its inputs takes its place on its inputs only when each of its senders has an object. Until then it reads nothing, also from a sender that runs, and the graph names the cause of the wait. Nothing else changes: a later new object of a component that lost its data still begins again, and its readers restart. (2026-12-30)
    > The question had three choices. His first answer: "answer is A" (the first object of a sender restarts no reader, and the reader keeps its place). Then: "stop the rule change i will reconsider" and "i dont want the rules to change so suddenly. why should this be an exception to the current rules that have been tested and validated already."
    > The choice he took, the form without an exception: "i think the real answer is C, audit hasnt started doing anything so shouldnt need to restart, it has no place"
    > His answer: "take c."

    It replaces the complete restart of a reader at the first object of its sender: that cannot happen any more. The price, which he knows: a reader of two senders waits until both have an object. It is rule G10 of the rules page. The three joined models are changed to it; the code follows.

105. When another sender lags, a record waits in the join at most one window, counted from when the record arrived. Time in which the reader itself did not work does not count: the window then counts from when the reader works again. (2026-12-31)
    > Claude's question: "`left` and `right` feed `joined`, with a window. `left` is quiet and `right` sends steadily. Today each record of `right` waits one full window, so `joined` falls behind and loses its place. Which rule?"
    > The choices: "A. Keep today's rule. B. A record waits at most one window from its arrival. C. As B, but only time in which `joined` works counts. I recommend C. D. A quiet sender is not waited for."
    > His answer: "Take C"

    Lines 27 (folded into 63) and 57 speak of a window for a sender that lags and do not say from when it counts. This line says it and replaces no line. It is in rule C5 of the rules page. The two models of the flow are changed to it; the code follows. A note of Claude, from the trial runs of the choices: after a stop of `left`, `joined` works through what `right` sent in the meantime faster than before, so more records of `left` can come late; this form of the rule makes that smaller and does not end it.

106. A component that is at rest, Stopped or Blocked, can become Failed directly. The table of the changes of state gets "Stopped to Failed" and "Blocked to Failed", and both cases use them: a stopped component whose object refuses a new setting, and a put-back that brings a damaged object back. (2026-12-31)
    > Claude's question: "A stopped `big-orders` refuses a new setting, or its damaged object is put back. It becomes Failed while at rest, which the table of state changes does not have. Which way?"
    > The choices: "A. The table stays, and the direct change is accepted only at a put-back. B. The table gets "Stopped to Failed" and "Blocked to Failed", and both cases use them. I recommend B."
    > His answer: "2 is B"

    Before it the table reached Failed only from Stopping, and the code published Starting, Stopping and Failed for a component at rest, with no hook. Line 95 (after a put-back the damaged object comes back, and the component is Failed) stands, and so does rule 17 of DrasiLib as a unit (a refused setting is an error). The table is in the model of the states, which rule P2 of the rules page points at. The models are changed to it; the code follows.

107. Four answers on requests for one component and on a put-back. (2026-12-31)
    - After a failed creation, a start request is refused, and the answer tells the program to ask for a retry.
    - A request for what is already so is answered with success, and nothing happens: a start for a component that runs, a stop for a component that is stopped and is not to run. No function of the component is called.
    - CHANGED by 110 on the same day, for a component that the change had built. As first written: When an all-or-nothing change is put back, a component that could not be built before that change is as it was: still failed, and a retry is the way out.
    - While the removal of a sender waits for a retry, because its `stop` failed for good, its reader is Blocked, and the cause names the clean-up of the sender.

    > Claude first asked with the numbers only ("Do you accept my picks (A, B, A, A) on questions 40 to 43?"). He answered: "i dont know what questions 40 to 43 are." Claude then wrote them out, numbered 1 to 4:
    > "1. `email` could not be built, and the program asks to start it. A. Refuse, and tell the program to ask for a retry. This is what happens today. B. The start builds `email` again and starts it. My pick: A. You decided earlier that only a retry is valid after a failed creation."
    > "2. The program asks for what is already so, for example to start `orders`, which runs. A. Refuse. This is what happens today. B. Answer OK, and nothing happens. My pick: B. A program need not read the state first, and no function of the component is called."
    > "3. An all-or-nothing change is put back, and `email` could not be built before that change. A. `email` is as it was: still failed, and a retry is the way out. This is what happens today. B. The put-back builds `email` again. My pick: A. A put-back leaves things as they were."
    > "4. `orders` is being removed, its `stop` fails for good, and the removal waits for a retry. What state does its reader `big-orders` show meanwhile? A. Blocked, with the cause "the clean-up of `orders`". This is what happens today. B. Running until `orders` has left, then Blocked. My pick: A. No data flows either way, and Blocked says so."
    > Claude said with them: "If you accept, only number 2 changes code. In all four I correct the part of the design that says otherwise."
    > His answer: "Accept all four"

    These were questions 40 to 43 of `../overhaul/call-sites.md`, section 9. In each, two of the accepted models said different things. This line replaces no line. Claude read the fourth answer as "from the moment the removal begins". Line 109 says it anew: with drain-then-stop the readers run on until the `stop` of the removed component has returned or has failed for good. The first, second and fourth answers are in rules P9, P5 and P13 of the rules page, and the third is in rule 21 of DrasiLib as a unit, with the first two in its rule 6. The models are changed to them: the model of DrasiLib as a unit for the first and the third, the model of the states for the second and the fourth. The code follows for the second; for the other three the code already does it.

108. The public API of DrasiLib: one rule and twelve answers of 2026-12-19, and two rules and three answers of 2026-12-20. (Entered in this file on 2026-12-31. Until then they were recorded only in the API design pages of that time, which are not in this repository.)
    - Every change of the graph goes through a full or partial definition. Easier methods that add one component are wanted.
    - Start, stop and retry of one component are operations. They are not stored in the definition.
    - There is no public `ComponentHandle`. `component("email")` returns plain data, and every call names the component.
    - The easier add methods are named shortcuts. Each sends a partial definition with one entry through `apply`, and takes the `Entry` of the builder.
    - A host follows state in two ways. A direct `watch()` is the base. The system source stays for graphs that use state as data.
    - The graph-level calls and the drain are for DrasiLib's own hosts, behind one named interface. An application host gets no `quiesce`.
    - The system source never publishes the failure text of a component. The host reads it from `watch()` or `component()`.
    - DrasiLib keeps no history of the events of a component.
    - A host reads logs as a direct stream.
    - The one general retry setting is written in the `instance` section of the definition, and a builder call overrides it for one process.
    - The methods of the builder are reviewed in the change after the API change.
    - The run-time methods that add built objects are folded into `apply`, as one more kind of request.
    - The stand-alone graph is not a public API. It is behind the same named interface as the graph-level calls.
    - The easier ways to create and use Continuous Queries are carried forward.
    - Everything in this work is a breaking change: no backward compatibility, and no plan for migration.
    - A request carries its options as words in the call. An options value stays for hosts that build options from data. This changes the detail of the answer on the shortcuts, where the options were an argument.
    - A program reads the results of a query through a results view: a named reaction in the definition, which appears in exports. A `subscribe` that the host owns comes later. There is no direct read without a reaction.
    - The word for a stored configuration is "snapshot".

    > The rule of 2026-12-19, in the message that asked for a review of another agent's proposal for the API: "I want you to look at something another agent prepared about the current API provided by DrasiLib. Every graph change must go through the submission of a full or partial graph definition, get diffed to figure out the graph changes, and then the graph will apply those changes. However, I think providing some easier methods to add specific components is a good idea instead of always dealing with definitions, but i am not sure the the notion of a ComponentHandle is a good idea as it seems to break the change by definition rule."
    > And in the same message: "However, the big problem is that the DrasiLib API contains 3 generations of styles of methods of graph management and.has never been cleaned up. I want you to get another agent to review the document and based on the way the graph works and based on the APIs provided by the other products you reviewed, suggest the most appropriate API to move forward with."
    > After the review Claude put twelve questions, one at a time, on 2026-12-19. For each: the question, the choice he took as Claude wrote it, and his answer.
    > 1. "Should a stop of one component be a recorded change to its entry's `autoStart`, or stay an operation that is not stored?" His answer: "Keep it an operation"
    > 2. "Should the public `ComponentHandle` be dropped?" The choice: "Drop it (my suggestion): `component("email")` returns plain data, and every call names the component." His answer: "Drop it"
    > 3. "Example: a host adds a reaction `audit` that logs what `big-orders` produces. Which shape should the add methods take?" The choice: "C. Named shortcuts (my suggestion). `lib.add_reaction("audit", Entry::kind("drasi.reaction/log").input("big-orders"), options)`. Each shortcut sends a one-entry partial definition through `apply` and returns what `apply` returns. It takes the same `Entry` that the builder's `with_reaction` takes today." His answer: "Named shortcuts"
    > 4. "How should a host follow the state of the graph?" The choice: "C. Both (my suggestion). `lib.watch()` is the base and works for an empty graph, during start and during stop. The system source stays for graphs that use state as data, for example "send a message when any component is Failed"." His answer: "Both ways"
    > 5. "Who may use the graph-level calls and the drain?" The choice: "C. One named interface for DrasiLib's own hosts (my suggestion). The calls that the instance host needs move behind one interface that is marked as not for application hosts. Application hosts get no `quiesce`." His answer: "DrasiLib's own hosts"
    > 6. "Should the system source ever publish a component's failure text?" The choice: "C. Never (my suggestion). The host is trusted and reads the text from `watch()` or `component()`. Graph data then never holds a secret, and no new setting is needed." His answer: "Never"
    > 7. "Should DrasiLib keep a history of each component's events?" The choice: "B. Drop the history (my suggestion). The client gets the state of `email` now, then each change. The past is in the log, where each failure is written as an error. The cost: what a new client of Drasi Server's event stream receives changes, which the proposal says it does not." His answer: "Drop the history"
    > 8. "How should a host read a component's logs?" The choice: "A. A direct stream (my suggestion, and the proposal's). One method, `logs(selector)`. Logs are many, and they have no meaning as graph data." His answer: "Direct stream"
    > 9. "Where should the one general retry setting be written?" The choice: "B. In the definition's `instance` section, with a builder call that overrides it for one process (my suggestion). The value is stored, diffed and exported. As with the other instance settings today, a changed value takes effect when the instance is next built." His answer: "In the definition"
    > 10. "When should the builder's methods be reviewed?" The choice: "B. In the next change (my suggestion). Two breaking changes, each easier to check. This change removes and renames no builder method; it adds only what your decisions need, such as the retry override." His answer: "In the next change"
    > 11. "What happens to the run-time methods that add built objects?" The choice: "A. Fold them into `apply`, as one more request kind for objects. `apply` then takes something that is not a definition." Claude's suggestion was the other choice, to remove them. His answer: "Fold into apply"
    > 12. "Does the stand-alone graph stay a public API?" The choice: "B. It moves behind the same named interface as the graph-level calls (my suggestion). The tests, benches and two examples turn the interface on in their build files. An application host sees one API. Nothing is removed, and the types that build a batch stay in the application API." His answer: "Behind the interface"
    > On 2026-12-20, in the message that asked for a review of that API against the rules of DrasiLib as a unit: "Also, given the prominance of Continuous Queries in drasi solutions, i previously asked an agent to implement some easier ways to interact with and create Continuous Queries (yes, they are an espacially important kind of compoennt). So i would like affordances such as these to be carried forward and not stripped out. We want to make the drasilib developers life and experience as easy as possible."
    > On the page that this review wrote: "The api-design-after-unit-rules looks good. When to move ahead with that?"
    > "To be clear, everything we are doing in these sessions is accepted to be a breaking change. There is no need to consider backward compatability and no need to plan for migration of existing code/solutions."
    > Claude then asked: "Three choices needed before the work starts (my recommendation is A in each):"
    > "1. How a request carries its options. Example: add `email` only if the configuration is still at revision 7. A. Words in the call: `lib.add_reaction("email", entry).expected_revision(7).await?`. An options value stays for hosts that build options from data, as Drasi Server does. B. An options argument on every call. This is what you decided on 2026-12-19, so A changes that detail."
    > "2. How a program reads the results of `big-orders`. A. A results view: a named reaction in the definition, which appears in exports. Later also a `subscribe("big-orders")` that the host owns and that goes away when the program drops it, as Drasi Server's live views do today. B. Only the results view, with no `subscribe` later. C. A direct read without a reaction. This breaks the present rule that results leave DrasiLib only through a reaction."
    > "3. The word for a stored configuration. A. "Snapshot" (`save_snapshot`, `apply_snapshot`, `export_snapshot`): the word of the rules and the code. B. "Saved configuration", so that "snapshot" means only the starting contents a reaction gets."
    > His answer: "I agree with A in each of the 3 choices. Also, I agree that you can commit and push after you finish the current work before that API work starts. Also, when you start the API work, I want you to hand it to an Opus-based subagent."

    This line replaces no line. Later lines say more on some of these subjects, and they stand: line 62 (a logged graph refuses a component that the host hands over as an object) and line 101 (one way to declare and control a query). On the pages: start, stop and retry as operations are rule 6 of `drasilib-as-a-unit.md`, snapshots are its section 6, and supplied objects are its rules 31 and 45 to 47. The API of a host, as it reads today, is section 3 of `../overhaul/call-sites.md`. A change to one of these answers is a change of a decision and needs the owner's yes.

109. A request says how its change stops components: drain-then-stop, or stop. Drain-then-stop is used when the request does not say. (2026-12-31)
    - It is an option of the request, like all-or-nothing, and it holds for every component that the change stops.
    - Drain-then-stop: a component that is removed finishes the records that wait for it. Then its readers finish what they got from it, stop, and are Blocked. When the `stop` of the removed component fails for good, nothing more is taken from it.
    - Stop: the removed component and its readers stop at once. What waits for the removed component is lost, and so is what its readers had not processed of its output.
    - With either, a component that only gets a new object and keeps its data loses nothing. It goes on where the old object stopped.

    > Claude's question, with `orders` that sends to `big-orders`, which sends to `email`: "You remove `big-orders` while it still has two orders to finish. Does `email` get those results?" The choices: "A (recommended): yes. `big-orders` finishes first, then `email` stops. If the `stop` of `big-orders` fails for good, nothing more is taken from it. This changes two graph rules, one unit rule, the models and the code. B: no, they are lost, as today."
    > His answer: "I think there should be an option when you submit a graph of whether the update process uses drain-then-stop or stop."
    > Claude then wrote the option as it is in the list above and asked: "Is the option described as you mean it?" His answer: "Yes, that is what I mean". And: "When a request does not say". His answer: "Drain-then-stop is the default (recommended)".

    His two words are those of line 2, where they are commands for the data flow of one component. This line changes line 34. It changes rules P5 and G5 of the rules page and rules 15 and 18 of DrasiLib as a unit. The models come first, then the code. A correction to the question: "as today" in choice B was wrong for the code. A run on 2026-12-31 showed that the code does drain-then-stop this way already: `email` got every result of a removed `big-orders`, in a best-effort change, in an all-or-nothing one, and when `orders` left with it. Only the models lost the results. In one case the code loses results too (tests of the same day): one change removes two senders of the same reader, for example `big-orders` and `rush-orders`, which `all-orders` reads, and the results of the one that finishes last do not reach it. New for the code are that repair, the option and the plain stop.

110. When an all-or-nothing change is put back, a component that could not be built before that change, and that the change had built, is built again with its settings from before the change. (2026-12-31)
    > Claude's question: "`email` could not be built, and an all-or-nothing change that had built it is undone. How does it become "creation failed" again, as you decided?" The choices: "A (recommended): allow one more state change, from Disposing to CreationFailed. B: build it again with its old settings, as the code does today."
    > The choice he took: "B: build it again with its old settings, as today"

    This replaces the third answer of line 107 for a component that the change had built. That build can fail again, and then a retry is the way out. A component that the change had not built yet stays as it was, because nothing was done to it (Claude's reading; the question was only about one that the change had built). The table of the changes of state does not change. It is rule 21 of DrasiLib as a unit. The two models that hold a put-back are changed to it. The code does it already, apart from one case (read on 2026-12-31): the component runs with the settings of the change, and the build with the settings from before fails once more. Then it runs on with the settings of a change that was put back.

111. Three answers where two of the models said different things. (2026-12-31)
    - The clean-up of a component failed while it was being removed, and then the host shuts the instance down: the component is still told to erase its data.
    - The same failed clean-up, and then a part that the component was built with leaves the graph: the component stays until somebody asks for a retry.
    - A person starts a component that has failed while its sender is not in the graph: the start is accepted, and the component waits for the sender.

    > Claude's question: "Two models disagree in three cases. I recommend: The clean-up of `email` failed during its removal, then the host shuts down: `email` is still told to erase its data. The same failed clean-up, then a part that `email` was built with leaves: `email` stays until someone retries. Someone starts a failed `big-orders` while `orders` is missing: accepted, and it waits for `orders`."
    > He accepted all three.

    This line replaces no line. The model of DrasiLib as a unit is changed for the first two, and the model of the states for the first and the third. The code does all three, apart from one case of the first: when it was the `stop` of the component that failed, a shutdown tells it to keep its data (read on 2026-12-31, `lib/src/graph/engine/controller/launch.rs`). That is a fault of the code.

## Part 2. Replaced. Do not bring back

- A buffer for each pipe. Replaced by the log of the port (18).
- A retry at the port. Withdrawn by the owner (12).
- Two forms of hand-over, with the graph asking through `next`. Replaced by push (11).
- Memory or stored chosen for each component or each connection. Replaced by one choice for the graph (24).
- Producers start first and the pipe is the only protection. Rejected (6).
- Taken off this list on 2026-12-26: "stopping every reader because one is slow". Since 44 and 45, waiting for a slow reader is the default.
- Claude's rule that a stop of a producer changes nothing at its readers (A12). The owner's rule is 46.
- One log for a whole component whose ports carry different data. Corrected by the owner (18).
- Claude's short name for a record: the log it is in plus the source change. Withdrawn on 2026-12-26; the name is 22.
- Claude's rule that a reader always gets its starting data from a provider. Corrected by the owner on 2026-12-26; the rule is 37.
- Readers of one port that ask for different formats, with one made record for each format. This was Claude's reading of 19. Corrected by the owner on 2026-12-28: a port has one schema, and that is what each reader gets (19).
- A source keeps a change until the end of the chain is done with it (the earlier reading of 23). Replaced by the owner on 2026-12-26: each log looks only at its own readers (60).
- A wait at a full buffer that is not a stop for the readers, so that `joined` goes on with `right` while `left` waits for the slow `audit`. Claude's pick of 2026-12-28. The owner objected the same day: `joined` would then behave differently when `left` stops and when `left` waits, and `left` would bring late records when it goes on. His words are in the last section of Part 5. On 2026-12-29 the owner changed his mind on the aim (line 82): a slow `audit` must not touch `left` or `joined`, and `left` does not wait at all. Since line 84 no sender waits for a reader.
- A sender that waits for a reader that has stopped, so that `right` waits for `joined` while `left` waits for `audit`. Not chosen by the owner on 2026-12-28: `right` goes on (67).
- Three options that the single rule of 2026-12-28 leaves no room for (68). This is Claude's reading, told to the owner the same day: the producer's setting to leave a slow reader behind (44); the component's setting to keep going when a producer of it stops (46); a reader that carries on after it missed changes (8).
- Giving an older line as a reason beside a newer rule on the same subject ("44 and 45 stand"). The owner, 2026-12-28: it shows a confused and inconsistent set. When he gives a rule, the older lines on the subject are marked replaced or folded in, in the same turn.
- A bootstrap stream that also carries the changes until the reader has caught up, and then switches to the buffer. Not chosen by the owner on 2026-12-28: the stream ends at the state (70).
- Taken off this list on 2026-12-29: "a sender that goes on past a reader that is still bootstrapping". Since 84 a sender never waits for a reader. What stays replaced: a reader that falls off and bootstraps again by itself. It is in error (82).
- A sender that waits at a full buffer for a reader, in any form. Replaced by 84 on 2026-12-29. The forms that were looked at: a sender waits for every reader that still processes, and the wait is a stop for its other readers (67); a sender waits for a reader that loads (71); a sender waits only while none of its running readers has taken the oldest record (Claude's choice C of 2026-12-29); a sender that is about to lose a reader waits and tells its readers the Graph Time of its last record (the owner's idea of 2026-12-29). On the scratch model each form that waits can leave a late record at a join.
- A reader that falls off a buffer and restarts completely by itself (63, 67, 72). Replaced by 82 on 2026-12-29: it is in error, and a person starts it.
- A behaviour for each situation of a reader that falls off a buffer: one for a reader that waited, one for a reader that loads, one for the case that every reader is behind. Claude's three open points of 2026-12-29. Withdrawn after 83; the rule is 84, the same for every reader.
- A warning at a fixed mark (a reader more than half a buffer behind is logged). Claude's proposal of 2026-12-29. Replaced by 88: the graph has logic that identifies slow readers.
- A reduce of a buffer that is refused while the buffer holds more than the new size. Not chosen by the owner on 2026-12-29: the oldest records go (89).
- What a sender knows about a reader limited to its position and its rate. Not chosen by the owner on 2026-12-29: it also sees what the reader is doing (90).
- In a logged graph, a sender that drops a record that `disk` does not have, with the size of the buffer as the only protection. Not chosen by the owner on 2026-12-29: the push or the reduce waits for `disk` (91). This wait is for `disk`. It is no wait for a reader, and line 84 stands.
- In a logged graph, a sender that takes no step until `disk` has its last one, whatever the size of its buffer. Not chosen by the owner on 2026-12-29: the wait follows the size of the buffer (91).
- A component with no object that gets the settings of an open all-or-nothing change while DrasiLib still prepares the change. This was how Claude's model of a host's change built such a component. Corrected by the owner on 2026-12-29: the preparation is isolated from the running graph (92).
- An all-or-nothing change that stays open while a component that it added waits for its sender. Not chosen by the owner on 2026-12-29: the change has ended as applied (94).
- A damaged object that is disposed at a switch of an all-or-nothing change, so that a put-back gives the component its previous settings on a new object. Claude's change to the model of a host's change. Not chosen by the owner on 2026-12-29: the damaged object comes back, and the component is Failed as before (95).
- Claude's rule that every exchange of the object of a node makes the component begin again, so that a put-back gives back the settings and not the data. Corrected by the owner on 2026-12-29: the component is asked what gets lost, and it keeps its data when it answers that it can (96).
- One start request that also ends the error of a reader that lost its place while it was stopped. Not chosen by the owner on 2026-12-29: the reader is Failed first (100).
- A component that always starts again completely after a failure. Not chosen by the owner on 2026-12-28: it goes on from where it was (72).
- A reader that keeps what it has and reads on when its sender restarts completely. Not chosen by the owner on 2026-12-28: the reader restarts completely too (73).
- Claude's understanding of startup before 2026-12-28, in the two draft models. The owner's rule is 69. (a) Starting data as one step that the graph does for the reader: it is a stream that the reader pulls. (b) Starting data that goes past the transforms and has no order: by default it goes through the transforms as if it came through the port, and the streams are processed in order. (c) A user's provider that stands in for one input and has a place in that sender's buffer: it is not from a sender port, the user is responsible for its data, and it primes the component before the component is ready to be sent data. (d) A producer that holds its first push until a reader that does not bootstrap has its place: that reader starts empty and processes what its inputs send.

## Part 3. Claude's additions

### What Claude added and took out for the one set of models (2026-12-28, after line 80)

None of this is the owner's decision. Each point is what line 77 or the rules of the flow needed, and a problem in one of them is Claude's to fix.

- Three rules of the plumbing and the flow together are Claude's. The page marks them (G4, G5, G6), and the model that holds them is not accepted.
  - A stop that lets a component finish is the drain of the flow: the component processes what was logged before the stop was asked for, and the stop returns when that is done. A stop after a failure ends the processing at once.
  - A component that is gone has no position, and no sender keeps a record for it. The buffers of its OUT ports stay for its readers to finish. So the readers of a removed sender finish its output and are then Blocked (line 34).
  - A new object of a component begins again as in a complete restart: its output begins with a new epoch, and each of its readers restarts completely.
- Taken out of the state model, because line 77 replaced it: the rule that a component starts only behind a started producer, and the example graph with a cycle. Why a graph has no cycle is now a rule of the plumbing and the flow together (G8): two components that read each other never get their starting data.
- Taken out of the parts-and-connections model, because the rules of the flow give them to every port: the four things a connection could claim or require (an output that can restart, an identity for each output record, a replay, a starting state). A connection now has no parts of its own, and an input is matched to an output by the name and the kind of the port only. So a query that keeps its state after a source that keeps none has no finding.
- Taken out of the model of what a component waits for: the example with a fault on a path, which had nothing left to show.
- The models that described today's code are in the archive (line 79). The guide of the model folder no longer names what only they covered: the steps by which the graph carries out a change, and start groups.

### What Claude added to test the models (2026-12-28, after line 81)

None of this is the owner's decision. A problem in one of them is Claude's to fix. None of these rules is on the page of rules: a new rule goes there only with his yes.

- A second join: the states with the logged graph and a crash (`graph_flow_logged`). Its rules are Claude's (LG1 to LG5 in its header):
  - The flow follows the states as in the join with the memory graph. Each change of the flow that follows a state goes onto the line of writes.
  - A new object of a component that stayed in the graph goes on from what the graph has kept for it. It does not begin again. (In a memory graph a new object begins again.)
  - Only a removal erases what the graph keeps for a component. A component that is added again begins again.
  - After a crash every component is built again, and starts if it is to run. The data is as `disk` has it. A component whose beginning `disk` does not have begins again.
  - An assumption: the definition, which components are to run and each switch are stored at once, and not on the line of writes.
- A third join: a change of the host while data flows (`unit_flow`). Its rules are Claude's (UF1 to UF4 in its header):
  - The flow follows the states as in the join with the memory graph.
  - A switch to a new object is a new object for the flow: the component begins again, and its readers restart completely. A switch back, when a change is put back, is a switch like any other. So a change that is put back puts the settings back, and not the data.
  - A staged object takes no part in the flow.
  - An update on the same object changes nothing in the flow.
- Checks that things finish, in every model that has steps: every stop returns, every removal ends, every shutdown ends, every change of the host ends (at the latest at its time limit), the graph comes to rest, and a wait ends once its cause is fixed. They hold for runs in which no step that the graph or a component can take by itself stays untaken for ever. They assume that every hook returns.
- New checks in accepted models. They change no rule: one step changes one component (the state model, for known defect 10); a load that a failure or a stop cut is not complete (both flow models, for known defect 38); the checks that things finish (the state model, and the model of what a component waits for); and a check for each rule break that the broken-rule tests showed no check noticed (seven in the state model, twelve in the topology model).
- One definition in an accepted model changed. The search for a cycle in the topology model followed at most five connections, so a ring of six or more components was accepted. It now follows as many connections as the graph has components. No rule changed: K6 always said that a cycle is refused.
- Three corrections in Claude's own models of DrasiLib as a unit, found by the tests: when a part leaves during an open change, the object of a component that the change removes is disposed too; a component that the graph builds anew with the settings of an open change, and that then fails, puts the change back (rule 55, first sentence); and an object that a failure damaged is not kept at a switch, so a put-back cannot start it again (rule P3 against rule 54; the owner has not decided this one).
- Two more corrections of Claude's own, found when the joins first went through the checker in full (2026-12-29). The check of the third join that says "only a new object begins again" was too strong: a component that started again on its same object after a put-back, and that its sender had pushed off a full buffer, starts again completely by the owner's rule for a full buffer, and the check now allows it. And in the model of a change of the host, the limit on requests of an example also counted the stops that DrasiLib makes by itself, so a change could not end when the limit was used up: the requests of a host now have a limit of their own (`HOST_REQUESTS`), and a check on every example says that the limit never holds DrasiLib back.
- A check in the model of a change of the host that DrasiLib does not rely on the time limit: every open change ends also when the limit never passes. Claude had first written the opposite as a witness. It holds on every example of that model, with the model's present answer to the question of a new component that waits for its sender (`../background/validation-findings.md`, question 4).
- The two checks that things finish in the model of DrasiLib as a unit (`drasilib_unit`), restated on 2026-12-29 when they first went through the checker in full. "Every change ends" now counts on the time limit: a change that waits for a missing part ends at the latest when its limit passes (rule U5 says so), and without the limit it can stay open. "The instance settles" now holds for runs in which each step that DrasiLib takes by itself is taken at some time, and in which the host has ceased to stop and start the instance and the missing part has ceased to come and go. A host that stops and starts the instance for ever can keep the status at Changing, because DrasiLib starts a component again before it disposes an old object that it kept. This is in `../background/validation-findings.md` as a fault of Claude's check, with the stronger promise as a choice for the owner.
- Checks added to the three joins on 2026-12-29, after their broken-rule tests ran for the first time and 7 of 20 broken rules went unnoticed. No rule changed. Each join now checks that `stop` returns only after the drain is over. The join with the logged graph checks that the flow has the beginning of every component that has an object, so a component whose beginning `disk` did not have at a crash begins again. In the join with the memory graph the check "one change disturbs only what reads the changed component" is stricter: of the components that begin again one is first, and every other one reads it. The model of a change of the host offers one more reading to a model that joins it (a component left Stopping in the last step).
- Records "for the checks only" in the two models of DrasiLib as a unit. No step reads them. They keep what the last steps did, so that a check can name a step that breaks a rule.
- The model of a change of the host (`unit_change`) lets another model hold back the return of a `stop`, and offers what such a model reads. Its steps are the same.
- Example graphs from the tutorials (`tutorial_graphs`), and a runner for random runs on the large ones (`simulate.py`).
- The runner of the checks (`check.py`): a run sees only the example graph that it checks, so a file can have any number of them; the whole-run checks of one example graph run together; a run over its time limit no longer ends the runner; and `--progress` prints a line when each run ends. How a run is judged is the same.
- The runner of the broken-rule tests (`mutants.py`): a test can say that a witness must be lost, for a change that makes the model do less and not more.
- What the tests found, with the questions for the owner, is in `../background/validation-findings.md`.

### What Claude added when the models took the rules for a full buffer and a slow reader (2026-12-29, after line 90)

None of this is the owner's decision. A problem in one of them is Claude's to fix. None of these rules is on the page of rules: a new rule goes there only with his yes.

- A draft rule in the three joins, for what lines 82 to 84 do not say: what the states do with a component that is in error. It is in the header of `graph_flow` as "the error rule", and it waits for him.
  - The graph fails a component that is Running and in error. It calls `stop` with `StopMode::Abort`. The component is Failed with a failure that the graph does not retry, and the list of what needs fixing names it.
  - A start request of the user ends the error. When the component is Running again, it starts completely.
  - A component that is not Running when it loses its place is failed in this way when it is Running again. So a reader that the user stopped, and that its sender pushed off meanwhile, fails when the user starts it, and starts completely only at a second start request. The other choice (one start request is enough) is the question for him.
  - The error ends too when the object of the component is gone.
- In the join with the logged graph (LG6 in its header): the end of an error goes onto the line of writes. The error is a part of the data of the component: a new object does not end it, a removal does, and after a crash it is as `disk` has it. The failure on record does not outlive the object or the crash, so the graph fails the component again when it is Running again.
- In the join with a change of the host (UF5 in its header): that model has no start request of a host, so an error ends there only with a new object. A component that a change stopped for a switch, and that started again on the same object because the change was put back, can be in error.
- One action added to the model of a change of the host (`unit_change`, not accepted): the graph fails a component for an error of the flow. It is no step of that model. Only the join calls it.
- A changed meaning of one check in each of the three joins (none is accepted). The check said: each step of a state is a step of the state model (or of the model of a change of the host). It now allows one more step: the graph fails a component that is in error. The state model itself is not changed.
- How the two accepted models hold lines 85 to 90. None of this is a rule.
  - The models have no speeds. A reader is called slow when it processes and has not processed the oldest record of a full buffer (line 88, by position). What a reader is doing (line 90) is in the models.
  - A component that checks before a push (line 87) makes its buffer one record larger each time the push would take a place. An example graph says which components check.
  - A change of the size of a buffer (line 86) is a step that an example graph allows a number of times, to sizes that the example names. A start by a person (line 82) is counted in the same way.
- Taken out of the two accepted models with the rules that lines 82 to 84 replaced: the checks and the witnesses of a sender that waits at a full buffer (`noComponentWaitsAtAFullBuffer`, `aSenderWaitsOnlyForAReaderThatProcesses`, `noSenderWaitsForAReaderThatLoads`, `noReaderThatProcessesLosesItsPlace`), and of the log of a reader that made its sender wait (`aReaderThatMakesItsSenderWaitIsLogged`, `onlyAReaderThatMadeItsSenderWaitIsLogged`). The additions A4 and A5 went with them.
- New checks in the two accepted models, each for a rule of the page: a sender never waits for a reader; a reader in error has no place on the input that caused it; the graph never starts a component that is in error; only a reader that processes is called slow, and it is called slow before a push takes its place; no buffer is over its size; every position is inside its buffer; the restart of the process ends every error. In the logged graph a change of a size goes through the line of writes like every other change, so a crash takes back one that `disk` did not have: an example shows it.
- The broken-rule tests of the five models follow the same change: the tests of a sender that waits are gone, and each new rule has tests of its own.

### What Claude added when the model of the logged graph took line 91 (2026-12-29)

None of this is the owner's decision. A problem in one of them is Claude's to fix.

- How the model holds the rule. A component that makes its buffer larger before a push (line 87) drops nothing, so it does not wait for `disk`. A step that sends nothing to a port does not wait for that port.
- A record that every reader with a position has processed leaves the buffer as before, whether `disk` has it or not. The rule is about what a push or a reduce drops.
- The check of the rule: no reader loses its place for a record that `disk` does not have. The model notes this at the step that moves the reader off.
- The check line of the finding is gone from the model (`noReactionIsInErrorBeforeDiskHasARecord`). The check of the rule holds on the same example, and a broken-rule test shows that the loss comes back when the wait is taken out.
- One new example in the model of the logged graph, for a reduce: a buffer of two records that `orders` can make one record, with `disk` three steps behind. The bound of the model for `disk` went from two steps to three for it.
- One new example in the join with the states: `orders` and `email` with `disk` two steps behind and a stop request. Every stop returns there, and the graph comes to rest.
- The words of S3 on the rules page got two sentences that point to L6. The header of the model of the memory graph has the same words, so its S3 changed with them. Nothing else in that model changed.

### What Claude added when the models took lines 92 to 100 (2026-12-29)

None of this is the owner's decision. A problem in one of them is Claude's to fix.

- Line 92, how the model of a host's change holds it. While DrasiLib prepares the change, the graph builds a component from the settings from before the change. That object then has its update to take, like every other object of the change. DrasiLib begins to apply the change only when no such build is in progress. A component that the change adds is not in the running graph yet: it waits for the change with its staged object, as before.
- Line 92 in the model of DrasiLib as a unit. That model held back the build of a component that was not built yet while a change of it was open, and gave it a staged object. Now the acceptance of an all-or-nothing change changes nothing in such a component, and the graph builds it from the settings from before the change while the change is prepared. A component that still has no object when DrasiLib begins to apply the change is built with the settings of the change, and a build that then fails puts the change back.
- Line 92, the checks. Two new checks: no object has the settings of a change that is still prepared, and DrasiLib does not begin to apply a change during a build. Three broken-rule tests show that the leak comes back without the rule.
- Since line 106 the table of the state model has the change from Stopped or Blocked to Failed. Each model that has no change of a host checks that none of its steps makes that change, so the table is as strict for those models as it was.
- Line 95, the rest. Outside an open change a damaged object is still disposed at the switch, because no put-back can ask for it. A damaged object that came back is replaced by a start request, as before the change.
- Line 94: one new example in the model of a host's change. A change that adds only `big-orders` ends as applied with `big-orders` Blocked.
- Lines 96 and 97 together, Claude's reading: a component that keeps its data goes on like after a stop and a start. Its epoch, its numbers and its positions stay, and no reader loses its place. Any other component begins again with a new epoch. The answer holds for the whole change, so a switch back follows it too.
- Line 96 in the model: the question to the component is not a step. An example says which components keep their data. Three new examples in the join of a host's change with the flow: both components keep their data, only the reader keeps it, and the whole-run checks.
- Line 96 outside a planned change: a new object that the graph builds by itself, in place of one that is gone, begins again in a graph that logs nothing.
- Line 96 with lines 83 and 85: a component that keeps its data can lose its place while it is stopped for its switch, as in any stop. Its new object is then Failed for the error. In an all-or-nothing change that is a failure of a part, so the change is put back, and the component is Failed with its old object too.
- Line 99: the rules that Claude wrote for the two other joins are on the rules page now, marked † (LG1 to LG6, UF1 to UF5). The headers of the five models no longer say that a rule waits for a decision.
- Line 100 is rule G9 on the rules page. The checks of the three joins that test it name it.

### What Claude added when the models took line 103 (2026-12-30)

None of this is the owner's decision. A problem in one of them is Claude's to fix. None of these points is a rule on the page of rules.

- Claude's reading of the line: it is about a drain that the user asked for on a component that is Running. A stop of the switch that comes while the graph stops the component, and the component drains for that stop, is accepted too and the switch is off for later, but that drain goes on to its end: a stop of a component returns only when its drain is over (G4), and a command has its effect only while the component is Running (G3). The owner can object.
- A field for the checks only in the two joined models (`stopped`: the components whose last command was a stop), and one check with it: a component that is Running and whose last command was a stop has its switch off, also after a crash in the logged graph. It is a check of F2.
- One new example in each joined model, because no example that was checked reached a stop during a drain: the pair `orders` and `big-orders` in the memory graph, and the pair with the reaction `email` in the logged graph, each with the switches on at first and up to two commands of the user (a drain, a stop). Each has a witness: a drain is cut by a stop, and a record from before the drain is still to process.
- The comment of one check in the two models of the flow now says what it covers: a drain that ends by itself has processed all that was logged before it was asked for; the check says nothing about a drain that a stop, a start or a failure ends earlier.

### What Claude added when the models took line 104 (2026-12-30)

None of this is the owner's decision. A problem in one of them is Claude's to fix. None of these points is a rule on the page of rules.

- Claude's reading of "has an object": an object now, not an object at some time before. When the object of `orders` is gone and `audit` has no place yet, `audit` waits until `orders` is built again. A component that has its place when the object of a sender goes keeps the place (G5).
- A component that starts from a bootstrap provider loads from the provider while it waits. It only takes its place later.
- In the model of a host's change a sender that has only a staged object has no object yet.
- A field for the checks only in the three joined models (`early`: the components that took their place while a sender had no object), and four checks: no component takes its place early; the first object of a sender restarts no reader; the cause of the wait is the sender without an object; and the notice of the single rule goes on down the graph during such a wait too. The check of the flow models for that notice says nothing during such a wait, because a component that can begin counts there as busy.
- Four new examples. In the memory graph: `orders` with two readers that start empty, and `left` and `right` with `joined`, which starts empty. In the logged graph: `orders` with a reader that starts empty and a reaction with a provider, and a crash. In the model of a host's change: `orders` with a reader that starts empty.

### The additions that the two accepted models of the flow carry

On 2026-12-28 the owner accepted the two models (line 74). The additions that the models carry are section 9 of `computation-graph.md` (A1 to A16 there). They are now a part of the accepted models, and so of the rule for the code. He did not decide them one by one, so they stay marked. The list below is the older list of 2026-12-26, with its own numbers.

Each of these came from Claude while drafting. None is a design decision. A problem found in one of them is Claude's to fix, not a choice for the owner.

- A1. Now the owner's: one line of writes, each step whole and in the order it happened (line 59).
- A2. Now the owner's: a source drops a change by its own readers (line 60). What is still Claude's: in a logged graph "past it" means that `disk` has the reader's step, not only memory. Told to the owner with the choice on 2026-12-26 as Claude's reading; he did not object.
- A3. A component in the middle that tells an outside system counts as an edge and waits for the store.
- A4. Replaced on 2026-12-26 by the owner's line 47.
- A5. What the merge does when one sender gives nothing: wait or go on, by the reason.
- A13. Now the owner's: the merge keeps the order of each sender (line 57).
- A6. Now the owner's: the number counts steps that `disk` does not have yet (line 61). What is still Claude's: it is one count for the whole graph, because there is one line of writes (59). Told to the owner on 2026-12-26; he did not object.
- A7. Withdrawn on 2026-12-26. It said that a reader added to a live graph always gets its starting data from a provider. The owner's rule is 37.
- A8. Now the owner's: a logged graph refuses a component handed over as an object (line 62).
- A9. A component that fails while the process lives goes on from its last step, whether `disk` has that step yet or not. The line of writes belongs to the graph, not to the component, so a failure of one component loses none of it. `disk` is read again only after a restart of the process. (Made exact on 2026-12-26; it said "goes on from the store".)
- A10. Now the owner's: the tuple of line 42 holds an epoch number. What is still Claude's is the reading of that word: the epoch number is the number that changes when the sequence numbering of a port begins again (after a restart of an mcg, or when a component is removed and added again). The accepted restart model and today's code have such a number.
- A11. The names of the flow switch states (Off, TurningOn, On, Stopping, Draining). Claude's word "format" for a port's codec is withdrawn (2026-12-28): the owner's word is "schema", and a port has one (19). Claude's "full log" rule was replaced on 2026-12-26 by the owner's lines 43 to 45.
- A12. Withdrawn on 2026-12-26. It said that a stop of a producer changes nothing at its readers. The owner's rule is 46: by default the component stops, and keeping going is the other choice.

### Claude's sorting of Part 1 into the two designs. Not confirmed

- The same in the mcg and the lcg: lines 1 to 22, 27 to 37, 39 and 41.
- The lcg only: 25, 26 and 59, and what happens after a crash.
- The mcg only: the data that flows is not logged (24, 41).

### Where Claude is not sure two of the owner's lines agree

Ask once, with both lines shown, before relying on either. Do not choose. Both are now open issues in Part 5.

- 20 and 23. Settled by the owner on 2026-12-26: line 60.
- Answer 7 of 2026-12-19 and lines 1 to 3. Settled by the owner on 2026-12-26: line 46.

## Part 4. Rules for working with this file

They are in `../AGENTS.md`, in the section "The rules pages and the record of decisions". They bind every agent that works on the design.

## Part 5. Open issues, as told to the owner on 2026-12-26

An issue is listed here only when no line of Part 1 says what happens. Each is taken one at a time. The owner's answer goes into Part 1 and the issue is deleted here.

### Both designs

Issues 1, 2, 3, 8, 9, 11 and 13 were answered by the owner on 2026-12-26 (lines 43 to 48, 52, 53, 54 and 57) and are deleted here.

10. The settings field that only the host reads (`queryConfig`), from line 50. Read in the code on 2026-12-26: it is a whole copy of the query as the caller wrote it in the query form. It names the query's inputs, its bootstrap provider and its state store inside the settings, and DrasiLib reads it to give the form back, to update the query and to connect an input that appears later. Line 32 says that no setting names another component. Left as it is for now by the owner (line 58). Nothing is decided for it, and the field is not changed.

12. How the merge treats the delay part as a sender (small). By line 55 the due notice of `big-orders` arrives at an input and passes through the merge, as every input does. The delay part sends nothing for long times, so the merge must not wait its window for it each time an order arrives. How it knows that is not said. Left as it is for now by the owner (line 58).

14. What line 6 means with a log for each port (asked on 2026-12-26, after the independent review of the mcg model). `orders` starts and pushes order 1 before `big-orders` has loaded its starting data. In the model that is allowed: order 1 is not handed to `big-orders`, and `big-orders` gets it when it loads, as part of its starting data. Line 6 says "A component does not send to a reader that is not ready", and Part 2 has "Producers start first and the pipe is the only protection. Rejected (6)". Here the producer does start first, and the protection is the starting data, not the pipe. The other reading: `orders` pushes nothing while a reader of it that runs with its flow on has not loaded. Claude's reading for now is the first, and the model marks it as Claude's. A reader that does not bootstrap takes its place before its producer pushes, in both readings.

### The lcg only

None open. Issues 4, 5, 6 and 7 were answered by the owner on 2026-12-26 (lines 59, 60, 61 and 62) and are deleted here.

### The mcg only

None seen. Its open issues are 10 and 12, under "Both designs".

### What Claude takes as following from Part 1. Not issues; the owner can object

From line 55 (2026-12-26):

- "All components" means every component that has an input: queries, other continuous models and reactions. A source has no input and gets no merge.
- One input passes straight on: now the owner's (line 57). Today's merge component does not do this: it holds a change until the same sender has sent a change that is later by the window, or until its longest wait is over.
- The merge makes no records of its own. So it adds no link to a record's name: `big-orders` still outputs `orders.7.big-orders.7`.

- After a restart of the process an mcg holds no logs and no positions. Every reader starts by line 37, and every component begins a new epoch, with a number it has not used before (24, 37, 41, 42). Without a new number two records would get the same id, one from before the restart and one from after. Where an mcg gets that number when nothing is stored, for example the time the process started, is not said.
- A sender that gives nothing at a merge: a record waits at most one window from its arrival, in which the reader works, and then the merge goes on, and what comes later is a late change (27, 28, 105).
- The two records of one order at a merge come in plain time order (27).
- A component in the middle that tells an outside system is at an edge and waits for the store like a reaction (26).
- A component that fails while the process lives goes on from its place, as the accepted restart rules say.
- The wait of lines 43 to 45 also goes upstream: a producer that waits takes no more input, so the logs it reads fill, and their producers wait by the same rule.
- A component that stopped because its producer stopped (46) starts again when the producer starts, as the accepted rule says today. Each component downstream applies its own setting.
- The record that the delay component of line 47 gives is an ordinary record in, with an id of its own by line 42.
- A reader that the graph holds for a moment during a change to the graph counts as running and slow, so its producer waits (44, 48). Told to the owner on 2026-12-26; he did not object.
- A component that loads again begins a new epoch: the logs of its out ports begin again, and each reader with a place in them is marked incomplete on that input (8, 30, 42). Without this, `email` or a query that reads `big-orders` would lack for ever the changes that `big-orders` missed and then got as starting data, and nothing would mark it. The model already does the same when a component is removed and added again. Added on 2026-12-26 while the mcg model was checked.
- A sender at a merge is a component, not an input (27, 57). Two ports of one component are one sender, so the merge does not wait its window between them. Added on 2026-12-26.
- The other choices that the two older draft models needed are listed in `mcg-lcg/replaced-2026-12-28/validation-mcg.md` and `validation-lcg.md` there, section 4 of each. They are Claude's, like everything in this list.
- A user cannot pause a component. The accepted lifecycle model and today's code give a pause only to the graph, around a change; no line of Part 1 gives one to a user. Checked on 2026-12-26.

### Claude's reading of what line 63 changes (2026-12-28). Not confirmed; the owner can object

- 18 and 19: a schema on an OUT port is optional. Whether the system still converts a record to that schema is asked (below).
- 27, 54 and 55: the time ordering with its window is a part of every component, with one inside buffer that the component works from. It is not a component in front.
- New: an IN port can have a chain of transformations for the changes that come in.
- 46: no setting to keep going is named. A component always stops when a sender of it stops or fails, and starts again only when all its IN ports are normal.
- 4, 46 and 48: the stop is by time. The graph tells each reader the clock time of the stop. The reader works through what came before that time, stops, tells its own readers, gives back what it had read and not worked through, and puts its place in each sender's buffer back.
- 8, 30 and 48: if its place falls off a sender's buffer while it is stopped, it starts again completely.
- This answers Claude's question of 2026-12-27 (`left` is stopped, `joined` stops, what does `right` do): `right` goes on, and `joined` starts again completely if its place falls off the buffer of `right`.
- Claude's own rule that a component gives its record on every OUT port or on none is withdrawn: the component decides for each port.
- From line 64, Claude's reading: each record carries the Graph Time at which it was pushed into its sender's OUT port, and that is the time compared with the Graph Time of the stop. The reorder window still sorts by Source Time. A component that stops this way tells its own readers the Graph Time at which it stopped.
- From line 64, Claude's reading: the path of a record is: the component creates the data for a port, the transforms of the OUT port, the buffer of the OUT port, the transforms of the reader's IN port, the reader's inside buffer. The transforms of an OUT port run once, when the component sends. The system converts nothing by itself any more, so the conversion "on demand, when the first reader takes it" of line 19 is gone; the schema is a definition that data is checked against.
- From lines 65 and 66, Claude's reading: the error is the same whether the component or a transform of the OUT port caused the mismatch. The transforms and the check of an OUT port run inside the component's send call. One step of a component is one transaction: the record it read, its state and what it sent to every OUT port are kept together or not at all. So when the component fails on the error, nothing of that step is kept, also not what it had sent to another OUT port in the same step, and the record it read is still unread and comes again when the component starts.
- The two draft models of that time followed the lines before 63. They are now in `mcg-lcg/replaced-2026-12-28/`. The models that were written new on 2026-12-28 from the rules page (now `computation-graph.md`) were accepted that day (line 74) and are in `drasi-core/lib/spec`.

### The owner's idea for a slow reader (2026-12-28), and what the small model showed. Decided as line 67

- His words, when he asked for a quick model:
    > "i want you to do a quick model for this and explore if it breaks if we use the same for handling slow readers if the sender pauses/waits on the for the slow reader. what i imagine happening, is the sender 'stops'. this will then send notifications to other readers that it has stopped, they will continue processing earlier (graph time) records and then stop. I think that this could cause a viable 'stuttering' of short bursts of activity rippling through the graph as the slow reader catches up. because all other affected readers stay in roughly the same time and reset their position in their sender buffers it feels like they should not run away, cause the slow reader to fall off the buffer. I think a small focused model should be able to prove/disprove this."
- The model is `fresh-approach/stutter.qnt`, a draft for this one question. `fresh-approach/results.md` has the result. `fresh-approach/component.svg` is the picture of a component that he asked for in the same turn.
- What the model showed. With one sender the idea holds: no reader falls off, every record gets through, and the stutter happens and goes on down the graph. With two senders it breaks: `left` waits for the slow `audit`, `joined` stops, `right` goes on, and `joined` loses its place in the buffer of `right` and must restart completely (63). The same happens in a diamond when the buffers let `rush-orders` get far enough ahead of `big-orders`.
- The model has the rule of line 67 as it was decided: a sender does not wait for a reader that has stopped.
- Claude gave three choices for `joined` while `left` waits for `audit`: go on with `right` (Claude's pick), stop with `right` waiting for it, or stop and restart completely when it falls off.
- His reply (2026-12-28), an objection to the first choice:
    > "if we just have left, right, and joined, and left stops, joined stops processing right when it reaches Graph Time. But when we add audit also on left and left stops providing data, joined behaves differently. There seems little point continuing to process right if left is not providing data and we will certainly end up with a bunch of out of order updates from left when it restarts."
- Claude's reading of the reply: the first choice is out (Part 2). `joined` behaves the same when `left` stops and when `left` waits at its full buffer.
- What follows from the rule, by reasoning and not from a model run (the model has no rates): `joined` stops only when the next record of `right` was pushed after `left` began to wait. Each new wait of `left` moves that time forward. So `joined` is never more than one wait of `left` behind `right`, and it falls off only when `right` pushes more than its whole buffer during one wait of `left`.
- Asked on 2026-12-28: does `right` go on, or does it wait for the stopped `joined`. Answered the same day: `right` goes on (67).
- Withdrawn on 2026-12-28: Claude's sentence that 44 and 45 stand beside 67. The single rule is 68.

### Startup after line 69 (2026-12-28)

- The two draft models of that time had Claude's older understanding of startup (Part 2). They are now in `mcg-lcg/replaced-2026-12-28/`. The accepted models in `drasi-core/lib/spec` have the three ways of lines 69 to 71.
- Open issue 14 (may a producer push before a reader has loaded) is answered by 69 to 71. No bootstrap: the reader starts empty and processes what its inputs send. The default: the sender goes on pushing while the reader pulls the state, the changes from the matching position wait in the sender's buffer, and the sender waits when that buffer is full. A user's provider: the bootstrap happens before the component is ready to be sent data.
- Asked on 2026-12-28: where the pulled stream ends. Answered the same day: it ends at the state (70).
- Asked on 2026-12-28: does `orders` wait for a reader that is still bootstrapping. Answered the same day: `orders` waits (71).
- Claude's readings of 69, told to the owner: every sender can give its current state as a stream; in the third way, after the priming, the component takes changes from its inputs as in the first way and asks no sender for its state; a provider has no OUT port and is not a sender.

### The owner's change for slow readers (2026-12-29, lines 82 to 90): what the scratch model showed

- The results are in `../background/scratch-results/slow-reader-new-rule-2026-12-29.md`. The scratch models and the runs are in `validation/slow-reader-comparison/new-rule-2026-12-29/`. They are copies of the flow model with switches. They are not design models, and nothing in `drasi-core/lib/spec` was changed.
- His rule as written, on four graphs (the join with `audit` and `email`, two joins on the same two senders, the diamond, the chain `orders` to `big-orders` to `email`), in exhaustive runs: no sender waits, no record is late, nothing restarts by itself, every other rule of the flow model holds, and every component that is not in error and not below one finishes its work. After one restart by an operator the whole graph can be up to date again.
- What the rule costs, as told to him on 2026-12-29:
    - A reader is dropped the first time it is one buffer behind. It does not have to be slow. A burst from a source is enough, and then every reader of that source is dropped. In every graph the model reaches a state where every component that is not a source is in error or below one. This part is reasoned: the model has no speeds.
    - A reader that only waited is dropped. In the diamond `big-orders` is dropped, `all-orders` gets the notice and waits, `rush-orders` goes on and pushes `all-orders` off. The model shows it.
    - A reader that still loads its starting data is dropped, and it is in error before it ran. The model shows it.
    - A reaction whose outside system is down for a moment is dropped. A restart by hand is a complete restart, so it gets the current result and not the changes that it missed. The model shows the drop in the chain. The loss is reasoned from the rule for a complete restart.
    - A source of its own (line 9) does not help a reader that is slower than its sender: that source does not wait for it either.
    - The error must be one that the graph's own retries leave alone (the state model retries a failure that can be retried, up to its limit). Nothing warns before the drop, where today the slow reader is logged.
- On 2026-12-29 Claude put three open points to him, each with a behaviour for one situation (all readers behind; a reader that was not processing; a reader that loads), and picked a different behaviour for each. He answered with line 83. Claude withdrew the three points and its picks.
- The simplest set, as told to him after line 83. It is line 82 as written, the same for every reader, with no exception:
    - A sender never waits for a reader. When its buffer is full and it has a new record, the oldest record leaves.
    - A reader that had not taken that record has lost its place. It is in error, and the graph never starts it again by itself. A person starts it, and it then starts again completely. This is the same for a reader that was slow, that waited for another sender, that was stopped, that had failed, or that still loaded.
    - The readers of a component in error wait, by the single rule (line 68). Nothing changes there.
- What this set takes out of the design: who a sender waits for (lines 67 and 71), the wait as a stop for the other readers (line 67), and the restart by itself of a reader that was pushed off (lines 67 and 72). No sender waits at a full buffer anywhere in the graph.
- More runs for this set (the join with `right` stopped and started again, and the join with one failure of `joined`): every rule holds, no record is late, no sender waits, and the run ends.
- Its one price: the size of the buffer is the only protection. Each cost in the list above is this one fact. So the size of a buffer is the promise that the graph makes to a reader: this far behind, and no further.
- One addition that Claude proposed with it, a new rule that needs his yes: the graph logs a reader that is more than half a buffer behind, so that there is a warning before the drop.
- The one other general set, and why Claude does not pick it: a sender does not drop its last running reader, so it waits while none of them has taken the oldest record. On the model it holds on four graphs, the chain loses nothing, and the state with everything in error cannot be reached. But a sender waits at a full buffer again. With `right` stopped and started again the model finds a late record, because `left` waited and made a change later than its Source Time. And `joined` can be in error while its record waits for `email`. The best-effort multicast sink of Project Reactor has this guard. This was Claude's pick (B) for the first of the three withdrawn points.
- The owner's idea of 2026-12-29, after the simplest set was told to him. His words: "what about if when a sender identified that it had a slow reader that it was about to lose, it waited and sent out the same wait@graph-time message that the graph sends when a component fails. the graph time it would use would be the most recent message it put in its buffer". It is a question, not a decision. On the scratch model (`../background/scratch-results/slow-reader-new-rule-2026-12-29.md`, the last section): on the chain, the two joins and the diamond every check passes. On the join with `audit` and `email` the rules hold, but a record is late, and `joined` is pushed off the buffer of `right` while it only waits. The Graph Time in the notice does not change this: with the time of the wait the record is late too. The cause is the wait: a sender that waited logs its records later than their Source Times, so the order of logging is no longer the order of Source Times, and a notice cuts by the order of logging.
- Decided on 2026-12-29: he took the simplest set (line 84) and added four things (lines 85 to 88). The warning that Claude proposed is replaced by line 88. The guard (the other general set) and his own idea of a sender that waits are in Part 2.
- The four things on the scratch model (`../background/scratch-results/slow-reader-new-rule-2026-12-29.md`, the last section). Each buffer got a size that its component can change. On the join, the two joins, the chain and the diamond every rule of the flow model holds and every run ends, whether a component makes a buffer larger or smaller at any time. A sender that makes its buffer larger each time a push would lose a reader never loses one: no component is in error, also with `right` stopped and started again.
- A correction of what Claude told him before, found in the same runs. "No record is late" under the three rules holds for a join that two sources feed, at every size that was run. In the diamond it held only because every buffer had one record: the slower of `big-orders` and `rush-orders` was put in error before its record could come late. With a buffer of two records, or with a buffer that grows, the slower one stays, its record comes after the window of `all-orders`, and it is delivered late and counted. The same happens under the rule before line 82 with a buffer of two records. So a larger buffer keeps a slow reader, and the price is that its records can be late at a join below it. The window of the join is what covers this.
- Decided on 2026-12-29 (line 89): what a reduce does when the buffer holds more than the new size. Two general choices were run. (a) The same rule as a push: the oldest records go, and a reader that was not past them is in error. (b) The reduce is refused while the buffer holds more than the new size. Both pass every check; under (a) the model shows a reduce that puts a reader in error. He chose (a).
- Decided on 2026-12-29 (line 90): what a sender is told about a reader also says what the reader is doing (it processes, it loads, it waits for another sender, it is stopped or has failed). A reader that waits processes no records and sits at the end of the buffer, the same as a slow reader, so without this neither the sender nor the logic of line 88 can tell them apart.
- Nothing on this subject is open with him. What is left is the change of the models.
- Claude's reading, not rules: line 86 gives no upper limit, so a component that always makes its buffer larger can use all the memory of the process; lines 85 to 87 are tools for the author of a component, and nothing grows by itself; what DrasiLib's own query component does with them is not decided. In a logged graph a change of the size of a buffer goes through the line of writes like every other change (added to A14 on the rules page).
- The models were changed on 2026-12-29, on his word "Change the models". `mcg.qnt` and `lcg.qnt` have lines 82 to 90. The three joins have them too, with Claude's draft rule for a component that is in error (Part 3). The rules page no longer says that the models are behind, and `../rules.py` agrees with the page. The results of the checks are in `../background/validation-findings.md`.
- Two questions came from the change, each with its choices run on a scratch model. Both are answered: they are lines 91 and 100. The runs are in `../background/scratch-results/slow-reader-model-change-2026-12-29.md`.
  - When the user starts a reader that lost its place while it was stopped, does that one start request also end the error? Answered by the owner on 2026-12-29: no, the reader is Failed first, and a second start request ends the error (100).
  - May a sender in a logged graph drop a record that `disk` does not have yet? Answered by the owner on 2026-12-29: no, the push or the reduce waits for `disk`, and the wait follows the size of the buffer (91).
- Not in the models: speeds. A reader is called slow there by its position.
