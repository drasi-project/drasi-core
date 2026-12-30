# Spot check of cited sources (2026-12-19)

1. **Kahn 1974. Could not open.** No readable copy of the original. A secondary source (Wikipedia) agrees: "reading from a channel is blocking while writing is non-blocking"; it also states unbounded FIFO channels and timing-independent results. Opened: https://en.wikipedia.org/wiki/Kahn_process_networks

2. **Reo. Supported**, but checked in Arbab's CWI report SEN-R0305 (2003), not the 2004 journal paper. It says Reo is "an exogenous coordination model wherein complex coordinators, called 'connectors' are compositionally built out of simpler ones". It also says entities "need not know each other", and it lists Sync, LossySync, FIFO1, Filter and SyncDrain channels. Opened: https://ir.cwi.nl/pub/4148/04148D.pdf

3. **BIP. Partly supported.** The SEFM/Dagstuhl paper says "Components are obtained as the superposition of three layers": behaviour (automata with ports), interactions (connectors) and priorities. This paper does not discuss deadlock-freedom or checking properties from the parts; that claim needs a different BIP paper (for example, the D-Finder work). Opened: https://drops.dagstuhl.de/storage/16dagstuhl-seminar-proceedings/dsp-vol08331/DagSemProc.08331.5/DagSemProc.08331.5.pdf

4. **Allen and Garlan. Supported**, but checked in the ICSE 1994 version ("Formalizing Architectural Connection"); the TOSEM 1997 PDF timed out twice. The paper has connector = roles + "glue specification" in a subset of CSP, a section "Compatibility of a port with a role" (based on CSP refinement), and a section on deadlock freedom. Opened: https://userweb.cs.txstate.edu/~rp31/papers/wright-icse16.pdf

5. **Lynch and Tuttle. Supported.** "Since every input action is enabled in every state, automata are said to be input-enabled ... unable to block its input." Opened: https://groups.csail.mit.edu/tds/papers/Lynch/CWI89.pdf

6. **Chandy and Lamport. Supported.** Markers: "The marker has no effect on the underlying computation". The algorithm "must run concurrently with, but not alter" the computation. Channels are "error-free, and to deliver messages in the order sent" (and have infinite buffers). Opened: https://lamport.azurewebsites.net/pubs/chandy.pdf

7. **Harel. Could not open** (the Edinburgh copy returned 410, the Weizmann copy reset the connection, and Crossref has no abstract). A search snippet of the abstract says statecharts "add three elements dealing with hierarchy, concurrency and communication"; this is consistent with the claim but is not proof.

8. **Naiad. Supported.** "v.ONNOTIFY(t) is invoked only after no further invocations of v.ONRECV(e,m,t'), for t' ≤ t, will occur." Progress tracking uses pointstamps and the "could-result-in" order. Opened: https://sigops.org/s/conferences/sosp/2013/papers/p439-murray.pdf

9. **DBSP. Supported. Yes, the results are machine-checked in Lean.** The VLDB version: "DBSP has only 4 operators" and "All the results in this paper have been formalized and checked using the Lean proof assistant." It claims "the first general and machine-checked theory of IVM". (The arXiv abstract does not mention Lean.) Opened: https://www.vldb.org/pvldb/vol16/p1601-budiu.pdf

10. **Consistent Regions. Partly supported; could not open the paper** (ACM returned 403; the vol9 PDF URL was wrong). The IBM abstract: a region runs "a variation of the Chandy-Lamport snapshot algorithm" and "the coupling of consistent states with data replay enables guaranteed tuple processing." The IBM Streams 4.3 documentation: "at-least-once processing"; "A start operator must be able to replay its output stream". The exactly-once condition (the outside system must detect duplicates or restore its state) appears only in an IBM blog seen through search, not opened. The paper is in PVLDB 9(13), pp. 1341–1352. Opened: https://research.ibm.com/publications/consistent-regions-guaranteed-tuple-processing-in-ibm-streams and https://www.ibm.com/support/knowledgecenter/en/SSCRJU_4.3.0/com.ibm.streams.dev.doc/doc/consistentregions.html

11. **Noria. Supported, with a title correction.** The real title is "Noria: dynamic, partially-stateful data-flow for high-performance web applications" (OSDI 2018). The paper supports "live changes to the data-flow graph"; changes "must adapt the data-flow without downtime"; missing state is rebuilt on demand by "upqueries". Read from a copy of the OSDI 2018 PDF that an earlier fetch in this project saved; URL not recorded

12. **Bornholt et al. Supported.** "Reference models are written in the same language as the implementation" (ShardStore is "over 40,000 lines of Rust"); "we apply property-based testing"; "prevented 16 issues from reaching production". Opened: https://cdn.amazon.science/77/5e/4a7c238f4ce890efdc325df83263/using-lightweight-formal-methods-to-validate-a-key-value-storage-node-in-amazon-s3-2.pdf

13. **Cirstea et al. Supported.** Trace checking is reduced to "a constrained model checking problem, realized using the TLC model checker" (with Java instrumentation). Finding: "detecting discrepancies between the specifications and the implementations in all cases." Opened: https://arxiv.org/abs/2404.16075

14. **Helland. Supported.** Headings: "Atomic Transactions Cannot Span Entities" and "Most Applications Use 'At-Least-Once' Messaging". The recipient must be "idempotent", so that "the processing of retried messages is harmless". Opened: https://www.cidrdb.org/cidr2007/papers/cidr07p15.pdf

15. **Rust tools (from the GitHub READMEs):**
- **Stateright:** "A model checker for implementing distributed systems"; a Rust actor library.
- **loom:** "runs a test many times, permuting the possible concurrent executions ... under the C11 memory model."
- **shuttle:** "a library for testing concurrent Rust code", using randomized concurrency testing (PCT).
- **turmoil:** "deterministic simulation testing of distributed systems"; it adds latency, drops, partitions and crashes on one thread.
- **madsim:** "a Rust async runtime similar to tokio, but with ... deterministic simulation."

Opened: github.com/{stateright/stateright, tokio-rs/loom, awslabs/shuttle, tokio-rs/turmoil, madsim-rs/madsim}

16. **ROS 2 QoS. Supported.** "Connections are only made if every policy of the requested QoS profile is not more stringent than that of the offered QoS profile." Reliability (publisher/subscription): BE/BE yes; BE/Reliable **no**; Reliable/BE yes; Reliable/Reliable yes. Durability: Volatile/Volatile yes; Volatile/Transient-local **no**; Transient-local/Volatile yes (new messages only); TL/TL yes (new and old messages). Opened: the ros2/ros2_documentation repo (rolling), source/ROS-Framework/interfaces/topics/About-Quality-of-Service-Settings.rst (docs.ros.org blocked bots).

17. **Kubernetes finalizers. Supported.** "Prevents the object from being removed until all items are removed from its metadata.finalizers field". The API sets deletionTimestamp, and the controller removes each finalizer. Opened: https://kubernetes.io/docs/concepts/overview/working-with-objects/finalizers/

18. **quint-connect. Supported; it has a published release.** README: "A model-based testing framework for Rust that connects Quint specifications with Rust applications"; it replays traces generated from a Quint spec against the code. crates.io has 0.1.0 and 0.1.1 (2025-12-19) and 0.1.2 (2026-05-25), but no GitHub releases. The repository has moved to github.com/quint-co/quint-connect (crates.io still lists informalsystems). Opened: https://github.com/informalsystems/quint-connect and https://crates.io/api/v1/crates/quint-connect
