# The rules and the checks that test them

`../rules.py` wrote this file from `computation-graph.md`, the six models of those rules in `lib/spec`,
and the two lists of broken-rule tests for `mcg.qnt` and `lcg.qnt` (`../mutants/`).
Do not change it by hand: change the page or a model, and run `python3 lib/spec/rules.py`.

- A check is a statement in a model that the model checker tests in every state that the small graphs can reach.
- A broken-rule test changes one rule in a copy of a model and expects a check to fail. It shows that the check
  does test the rule.
- † marks a rule that Claude added. The owner did not decide it on its own.

## Each rule

| Rule | Checks | Broken-rule tests |
|---|---|---|
| **P1.** One state | `blockedWaitsForInput` (component_state)<br>`stateMatchesObject` (component_state)<br>`stoppedCanStart` (component_state) |  |
| **P2.** Hooks | `callNamesTheStateBefore` (component_state)<br>`documentedTransitions` (component_state)<br>`hooksOnlyWhereValid` (component_state)<br>`initializationFailureOnlyFromCreating` (component_state)<br>`onlyAChangeOfAHostFailsAtRest` (component_state)<br>`stoppingCallsStop` (component_state) |  |
| **P3.** The graph decides the state | `aChangeStopsInItsWay` (component_state)<br>`damagedObjectNeverStarted` (component_state)<br>`everyStopReturns` (component_state)<br>`failureIsShown` (component_state)<br>`oneStepChangesOneComponent` (component_state)<br>`onlyAChangeOfAHostFailsAtRest` (component_state)<br>`onlyAFailureAborts` (component_state)<br>`retiringNeverActive` (component_state)<br>`stoppingCallsStop` (component_state) |  |
| **P4.** What a component depends on | `activeHasItsInputs` (component_state)<br>`causeIsOwnOrAbsentProducerOrHeldResource` (component_state)<br>`nothingToFixRunsWhatItCan` (component_state)<br>`oneStepChangesOneComponent` (component_state)<br>`stoppedCanStart` (component_state) |  |
| **P5.** A producer leaves the graph | `aChangeStopsInItsWay` (component_state)<br>`aComponentFinishesInItsTurn` (component_state)<br>`aComponentThatStopsAtOnceKeepsItsPlace` (graph_flow)<br>`aComponentThatStopsAtOnceProcessesNothingMore` (graph_flow)<br>`aProducerThatLeavesBlocksItsSubscribers` (component_state)<br>`aProducerThatLeavesFinishesFirst` (component_state)<br>`aProducerThatLeavesStaysWhileItIsRead` (component_state)<br>`aReaderFinishesTheOutputOfEachRemovedSender` (graph_flow)<br>`aReaderGetsAllThatARemovedSenderSent` (graph_flow)<br>`aRemovalIsInProgressUntilItEnds` (component_state)<br>`aRemovalThatWaitsIsACauseForItsSubscribers` (component_state)<br>`aRemovedComponentFinishesWhatWaitsForIt` (graph_flow)<br>`activeHasItsInputs` (component_state)<br>`blockedWaitsForInput` (component_state)<br>`noUpdateDuringARemoval` (component_state)<br>`nothingIsTakenFromASenderThatIsGivenUp` (graph_flow)<br>`onlyAFailureAborts` (component_state)<br>`onlyAStopOfAChangeAborts` (component_state)<br>`retiringNeverActive` (component_state) |  |
| **P6.** A resource goes away | `heldResourceHasAFix` (component_state)<br>`resourceOutlivesObjects` (component_state) |  |
| **P7.** A connection that does not fit | `activeHasItsInputs` (component_state)<br>`blockedWaitsForInput` (component_state) |  |
| **P8.** Retries | `creationFailedAfterItsCleanup` (component_state)<br>`everyRemovalEnds` (component_state)<br>`everyShutdownEnds` (component_state)<br>`everyStopReturns` (component_state)<br>`graphCountsItsRetries` (component_state)<br>`retriesWithinLimit` (component_state)<br>`startRequestCountsFromZero` (component_state) |  |
| **P9.** Requests | `aComponentFinishesInItsTurn` (component_state)<br>`aRequestForWhatIsAlreadySoChangesNothing` (component_state)<br>`aStartOfAFailedComponentThatCannotStartIsRecorded` (component_state)<br>`everyRemovalEnds` (component_state)<br>`fixIsAValidRequest` (component_state)<br>`noStartOrStopAfterFailedCreation` (component_state)<br>`noStartOrStopWhileItStops` (component_state) |  |
| **P10.** What a component keeps | `removalErasesSavedState` (component_state)<br>`savedStateKeptUntilRemoval` (component_state) |  |
| **P11.** A node that waits for its change | `onlyAPendingNodeWaitsForItsChange` (component_state) |  |
| **P12.** The status of the graph | `aRemovalIsInProgressUntilItEnds` (component_state)<br>`nothingToFixRunsWhatItCan` (component_state)<br>`theGraphSettles` (component_state) |  |
| **P13.** What needs fixing | `aRemovalThatWaitsIsACauseForItsSubscribers` (component_state)<br>`causeIsOwnOrAbsentProducerOrHeldResource` (component_state)<br>`entryHoldsBackWhatWaits` (component_state)<br>`everyWaitIsExplained` (component_state)<br>`fixIsAValidRequest` (component_state)<br>`heldResourceHasAFix` (component_state)<br>`needsFixingMatchesTheStates` (component_state)<br>`nothingToFixRunsWhatItCan` (component_state)<br>`startedHasNoCause` (component_state)<br>`whatLeavesNeedsOnlyItsCleanUp` (component_state) |  |
| **P14.** Shutdown | `aShutdownCallsAFailedCleanupAgain` (component_state)<br>`everyShutdownEnds` (component_state)<br>`shutdownLeavesNoObject` (component_state) |  |
| **K1.** The parts | `namesAreUnique` (graph_topology) |  |
| **K2.** A connection | `connectionsJoinOutputToInput` (graph_topology)<br>`findingNamesOnlyWhatIsMissing` (graph_topology) |  |
| **K3.** Roles | `rolesConnectTheRightWay` (graph_topology)<br>`rolesHaveTheirPorts` (graph_topology) |  |
| **K4.** What a component requires and provides | `claimsAtSitesOfTheKind` (graph_topology)<br>`declarationsWithinKindLists` (graph_topology) |  |
| **K5.** The match | `satisfiedHasAllItRequires` (graph_topology)<br>`scopeIsWhatHostAndResourcesGive` (graph_topology) |  |
| **K6.** No cycle | `aRingOfAnyLengthIsACycle` (graph_topology)<br>`everyGroupHasAFirst` (graph_topology)<br>`noCycle` (graph_topology) |  |
| **T1.** What is refused | `acceptedEntriesHaveNoFault` (graph_topology)<br>`entriesFollowTheirKind` (graph_topology)<br>`noEntryAppliedWithoutItsPlugin` (graph_topology)<br>`refusedChangeChangesNothing` (graph_topology)<br>`refusedOnlyForARealFault` (graph_topology)<br>`refusedOnlyForItsOwnEntry` (graph_topology) |  |
| **T2.** What waits | `missingPluginHoldsOnlyItsKind` (graph_topology)<br>`noSilentWait` (graph_topology)<br>`pluginChangeKeepsTheDefinition` (graph_topology)<br>`refusedOnlyForARealFault` (graph_topology) |  |
| **T3.** A removal is never refused | `removalNeverRefused` (graph_topology) |  |
| **T4.** Matched again | `answerMatchesTheGraph` (graph_topology) |  |
| **D1.** Every wait has a finding | `listNamesEveryWait` (graph_topology)<br>`noSilentWait` (graph_topology)<br>`satisfiedHasAllItRequires` (graph_topology)<br>`scopeIsWhatHostAndResourcesGive` (graph_topology) |  |
| **D2.** What a finding says | `findingNamesOnlyWhatIsMissing` (graph_topology)<br>`findingSaysWhatIsWrong` (graph_topology) |  |
| **D3.** When a finding changes | `findingChangesOnlyWithItsParts` (graph_topology) |  |
| **V1.** Validation | `answerMatchesTheGraph` (graph_topology) |  |
| **V2.** What needs fixing | `listNamesEveryWait` (graph_topology) |  |
| **W1.** One graph, two views | `lifecycleInputsMatchTheDefinition` (dependency_wait) |  |
| **W2.** Cannot be built | `aWaitEndsWhenItsCauseIsFixed` (dependency_wait)<br>`cannotBeBuiltIsPending` (dependency_wait)<br>`noStartWithoutTheParts` (dependency_wait)<br>`theGraphSettles` (dependency_wait) |  |
| **W3.** Cannot start | `aWaitEndsWhenItsCauseIsFixed` (dependency_wait)<br>`cannotStartIsBlocked` (dependency_wait)<br>`theGraphSettles` (dependency_wait) |  |
| **W4.** One answer | `everyFindingIsInTheList` (dependency_wait)<br>`listAndFindingsAgree` (dependency_wait) |  |
| **C1.** Ports | No check. These are how the models are built: components, ports and connections, and a provider that is not one of them. There is nothing to check. |  |
| **C2.** The buffer of an OUT port | `aBufferKeepsWhatAReaderHasNotProcessed` (mcg and lcg)<br>`aReaderGetsEachRecordOnceAndInOrder` (mcg and lcg)<br>`everyPositionIsInsideItsBuffer` (mcg and lcg)<br>`noBufferIsOverItsSize` (mcg and lcg) | 3 |
| **C3.** What an OUT port carries | No check. These are about what a record holds, and the models have no contents. A send that is refused under C3 ends as a failed step with nothing of it kept, and the models have that. |  |
| **C4.** An IN port | No check. These are about what a record holds, and the models have no contents. A send that is refused under C3 ends as a failed step with nothing of it kept, and the models have that. |  |
| **C5.** The join | `noRecordIsLate` (mcg)<br>`noRecordWaitsLongerThanItsWindow` (mcg and lcg)<br>`theCountOfLateRecordsIsRight` (mcg)<br>`theInsideBufferKeepsTheOrderOfEachPort` (mcg and lcg)<br>`theJoinKeepsTheOrderOfEachSender` (mcg and lcg)<br>`theJoinTakesTheEarliestSourceTime` (mcg and lcg)<br>`theJoinWaitsItsWindowForASenderThatLags` (mcg and lcg)<br>`timePassesWhileARecordIsYoung` (mcg and lcg) | 7 |
| **C6.** One step | `aReaderGetsEachRecordOnceAndInOrder` (mcg and lcg) | 1 |
| **C7.** Stores | No check. These are about what a record holds, and the models have no contents. A send that is refused under C3 ends as a failed step with nothing of it kept, and the models have that. |  |
| **C8.** Two times | `theGraphKnowsWhenAComponentCeased` (mcg and lcg) |  |
| **C9.** The id of a record | No check. The models have the port, the epoch and the sequence number of a record, and not the chain. |  |
| **C10.** Delayed work of a query | No check. The models have no delayed work. |  |
| **S1.** The single rule | `aComponentThatDoesNotProcessHoldsNothingRead` (mcg and lcg)<br>`aComponentWaitsOnlyAfterItProcessedWhatWasLoggedBefore` (mcg and lcg)<br>`aComponentWithOneSenderThatWaitsHasNothingLeft` (mcg and lcg)<br>`aPausedComponentHoldsItsReaders` (graph_flow)<br>`afterANoticeOnlyEarlierRecordsAreProcessed` (mcg and lcg)<br>`inTheEndTheWorkIsDone` (mcg)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`theGraphKnowsWhenAComponentCeased` (mcg and lcg)<br>`theNoticeGoesOnAlsoDuringAWaitForAnObject` (graph_flow)<br>`theNoticeGoesOnDownTheGraph` (mcg and lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 8 |
| **S2.** Working again | `aComponentWaitsOnlyWhileASenderIsNotNormal` (mcg and lcg)<br>`aWaitEndsWhenItsCauseIsFixed` (graph_flow)<br>`inTheEndTheWorkIsDone` (mcg)<br>`onlyANormalComponentHandlesData` (mcg and lcg)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 1 |
| **S3.** A sender never waits for a reader | `aComponentThatFailedForItsErrorIsNamed` (graph_flow)<br>`aReaderInErrorHasNoPlaceOnTheInputThatCausedIt` (mcg and lcg)<br>`aReaderIsNotTooSlowForARemovedSender` (graph_flow)<br>`aSenderNeverWaitsForAReader` (mcg and lcg)<br>`inTheEndTheWorkIsDone` (mcg)<br>`noComponentIsInError` (mcg)<br>`noComponentRestartsCompletely` (mcg)<br>`oneChangeDisturbsOnlyWhatReadsIt` (graph_flow)<br>`onlyANormalComponentHandlesData` (mcg and lcg)<br>`onlyARequestOfTheUserEndsAnError` (graph_flow)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`theGraphKnowsWhenAComponentCeased` (mcg and lcg)<br>`theGraphNeverStartsAComponentThatIsInError` (mcg and lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 5 |
| **S4.** The graph identifies slow readers | `aReaderThatProcessesIsCalledSlowBeforeAPushTakesItsPlace` (mcg and lcg)<br>`onlyAReaderThatProcessesIsCalledSlow` (mcg and lcg) | 2 |
| **S5.** Coming back after a failure | `aLoadThatWasCutIsNotComplete` (mcg and lcg)<br>`noComponentIsInError` (mcg)<br>`noComponentRestartsCompletely` (mcg)<br>`onlyARequestOfTheUserEndsAnError` (graph_flow)<br>`theGraphNeverStartsAComponentThatIsInError` (mcg and lcg) | 1 |
| **S6.** When the rule applies | `dataFlowsOnlyThroughARunningComponent` (graph_flow) |  |
| **S7.** What a sender can know | `onlyAReaderThatProcessesIsCalledSlow` (mcg and lcg) | 1 |
| **S8.** The size of a buffer | `aReaderInErrorHasNoPlaceOnTheInputThatCausedIt` (mcg and lcg)<br>`everyPositionIsInsideItsBuffer` (mcg and lcg)<br>`noBufferIsOverItsSize` (mcg and lcg)<br>`noComponentRestartsCompletely` (mcg) | 2 |
| **S9.** A check before a push | `noComponentIsInError` (mcg) | 1 |
| **B1.** No bootstrap | `aReaderThatIsNotReadyHasNoPosition` (mcg and lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 1 |
| **B2.** From its inputs (the default) | `aLoadThatWasCutIsNotComplete` (mcg and lcg)<br>`aReaderThatLoadsKeepsItsPosition` (mcg and lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 2 |
| **B3.** From a bootstrap provider that the user names | `aReaderThatIsNotReadyHasNoPosition` (mcg and lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 1 |
| **B4.** Where the stream of B2 ends | `aReaderGetsEachRecordOnceAndInOrder` (mcg and lcg)<br>`aReaderThatLoadsKeepsItsPosition` (mcg and lcg) | 1 |
| **B5.** A reader that is still loading under B2 | `aReaderThatLoadsKeepsItsPosition` (mcg and lcg)<br>`aSenderNeverWaitsForAReader` (mcg and lcg)<br>`inTheEndTheWorkIsDone` (mcg)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 2 |
| **B6.** A complete restart | `aBufferHoldsOnlyRecordsOfThePresentEpoch` (mcg and lcg)<br>`aComponentThatStartsAgainHasNothingLeft` (mcg and lcg)<br>`onlyANormalComponentHandlesData` (mcg and lcg)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 4 |
| **B7.** A complete restart goes on down the graph | `aBufferHoldsOnlyRecordsOfThePresentEpoch` (mcg and lcg)<br>`aReaderGetsEachRecordOnceAndInOrder` (mcg and lcg)<br>`everyPositionIsInsideItsBuffer` (mcg and lcg)<br>`oneChangeDisturbsOnlyWhatReadsIt` (graph_flow) | 2 |
| **F1.** Plumbing and flow are separate | `dataFlowsOnlyThroughARunningComponent` (graph_flow)<br>`onlyANormalComponentHandlesData` (mcg and lcg) | 1 |
| **F2.** Three commands | `aComponentThatTheUserStoppedIsOff` (graph_flow)<br>`aDrainProcessesAllThatWasLoggedBeforeItWasAsked` (mcg and lcg)<br>`aDrainRunsOnlyWhereThereIsSomethingToFinish` (mcg and lcg)<br>`aDrainTakesOnlyWhatWaitedWhenItWasAsked` (mcg and lcg)<br>`everyStopReturns` (graph_flow)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg) | 4 |
| **F3.** No retry at a port | No check. These are about calls, not about the flow. |  |
| **M1.** The memory graph (mcg) | `theRestartOfTheProcessEndsEveryError` (mcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (mcg) | 3 |
| **L1.** The logged graph (lcg) has one line of writes | `inTheEndTheWorkIsDone` (lcg)<br>`theLineOfWritesHoldsEveryStepInOrder` (lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (lcg) | 2 |
| **L2.** How far ahead | `diskIsNeverMoreThanAheadStepsBehind` (lcg) | 1 |
| **L3.** The two edges wait for `disk` | `aChangeIsAcceptedOnlyWhenDiskHasIt` (lcg)<br>`aReactionIsGivenOnlyWhatDiskHas` (lcg)<br>`inTheEndTheWorkIsDone` (lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (lcg) | 2 |
| **L4.** After a crash | `allTheRulesHold` (lcg)<br>`inTheEndTheWorkIsDone` (lcg)<br>`noAcceptedChangeIsTakenBack` (lcg)<br>`whenNothingMoreCanHappenTheWorkIsDone` (lcg) | 1 |
| **L5.** Only by definition | No check. These are about calls, not about the flow. |  |
| **L6.** A sender drops only what `disk` has | `aReaderLosesItsPlaceOnlyForWhatDiskHas` (lcg) | 3 |
| † **A1.** The Graph Time of a record is the Graph Time at which it was pushed onto its buffer. | `aComponentWithOneSenderThatWaitsHasNothingLeft` (mcg and lcg)<br>`afterANoticeOnlyEarlierRecordsAreProcessed` (mcg and lcg) | 1 |
| † **A2.** "Past it" means processed. | `aBufferKeepsWhatAReaderHasNotProcessed` (mcg and lcg) |  |
| † **A3.** A reader that has not started yet has no position, and nothing is kept for it. | `aReaderThatIsNotReadyHasNoPosition` (mcg and lcg) |  |
| † **A6.** The buffers of the component's OUT ports begin again with a new epoch. | `aBufferHoldsOnlyRecordsOfThePresentEpoch` (mcg and lcg)<br>`everyPositionIsInsideItsBuffer` (mcg and lcg) | 1 |
| † **A7.** A sender can give its state when it has its own starting data, has not failed, has not lost its place and is switched on. | `aComponentLoadsOnlyFromSendersThatCanGiveTheirState` (mcg and lcg) | 1 |
| † **A8.** A reader that is loading goes on with its load when a sender waits. | `aComponentLoadsOnlyFromSendersThatCanGiveTheirState` (mcg and lcg) | 1 |
| † **A9.** A component that does not load from its inputs takes its position at the end of each sender's buffer at the moment it is ready. | `aLoadThatWasCutIsNotComplete` (mcg and lcg)<br>`aReaderThatIsNotReadyHasNoPosition` (mcg and lcg) |  |
| † **A10.** A bootstrap provider is not a sender. | No check. These are how the models are built: components, ports and connections, and a provider that is not one of them. There is nothing to check. |  |
| † **A11.** A component that fails or is stopped gives back what it had read. | `aComponentThatDoesNotProcessHoldsNothingRead` (mcg and lcg)<br>`aComponentThatStopsAtOnceKeepsItsPlace` (graph_flow) |  |
| † **A12.** A drain and the single rule use the same test: the component processes the records that were logged before a Graph Time. | `aDrainProcessesAllThatWasLoggedBeforeItWasAsked` (mcg and lcg)<br>`aDrainRunsOnlyWhereThereIsSomethingToFinish` (mcg and lcg)<br>`aDrainTakesOnlyWhatWaitedWhenItWasAsked` (mcg and lcg)<br>`noDrainIsStuck` (graph_flow) | 1 |
| † **A13.** After a restart of the process each switch is as the user left it. | `aDrainRunsOnlyWhereThereIsSomethingToFinish` (mcg and lcg) | 1 |
| † **A14.** Every other change of a logged graph goes through the same line of writes: a command of the user, a start, a complete restart, a change of the size of a buffer (S8). | `theLineOfWritesHoldsEveryStepInOrder` (lcg) | 3 |
| † **A15.** A reaction takes its position in a sender's buffer, and the state of a sender, only when `disk` has every step of that sender. | `aReactionIsGivenOnlyWhatDiskHas` (lcg) | 2 |
| † **A16.** A crash begins no new epoch. | `noAcceptedChangeIsTakenBack` (lcg) |  |
| **G1.** Who takes part in the flow | `dataFlowsOnlyThroughARunningComponent` (graph_flow)<br>`theRulesOfTheFlowHold` (graph_flow) |  |
| **G2.** A sender that does not run | `aWaitEndsWhenItsCauseIsFixed` (graph_flow)<br>`onlyStepsOfTheStates` (graph_flow)<br>`theRulesOfTheFlowHold` (graph_flow)<br>`theRulesOfTheStatesHold` (graph_flow) |  |
| **G3.** The switch is the user's | `dataFlowsOnlyThroughARunningComponent` (graph_flow)<br>`theSwitchIsTheUsers` (graph_flow) |  |
| † **G4.** A stop with a drain, and a stop at once | `aComponentThatStopsAtOnceProcessesNothingMore` (graph_flow)<br>`aPausedComponentHoldsItsReaders` (graph_flow)<br>`dataFlowsOnlyThroughARunningComponent` (graph_flow)<br>`everyStopReturns` (graph_flow)<br>`noDrainIsStuck` (graph_flow)<br>`stopReturnsOnlyAfterTheDrain` (graph_flow) |  |
| † **G5.** A component that is gone | `aComponentThatStopsAtOnceKeepsItsPlace` (graph_flow)<br>`aComponentThatStopsAtOnceProcessesNothingMore` (graph_flow)<br>`aComponentWithoutAnObjectHoldsNoPlace` (graph_flow)<br>`aPausedComponentHoldsItsReaders` (graph_flow)<br>`aReaderFinishesTheOutputOfEachRemovedSender` (graph_flow)<br>`aReaderGetsAllThatARemovedSenderSent` (graph_flow)<br>`aReaderIsNotTooSlowForARemovedSender` (graph_flow)<br>`aRemovedComponentFinishesWhatWaitsForIt` (graph_flow)<br>`nothingIsTakenFromASenderThatIsGivenUp` (graph_flow) |  |
| **G6.** A new object, and the data of the component | `aNewObjectBeginsAgain` (graph_flow)<br>`oneChangeDisturbsOnlyWhatReadsIt` (graph_flow) |  |
| **G7.** Every wait has a cause | `aWaitForAnObjectHasThatSenderAsItsCause` (graph_flow)<br>`everyWaitHasACauseThatTheGraphNames` (graph_flow)<br>`theFlowNeverStopsByItself` (graph_flow)<br>`theGraphComesToRest` (graph_flow) |  |
| **G8.** Why a graph has no cycle | `aGraphWithoutACycleGetsItsStartingData` (graph_flow)<br>`aWaitEndsWhenItsCauseIsFixed` (graph_flow) |  |
| **G9.** A reader in error is Failed | `aComponentThatFailedForItsErrorIsNamed` (graph_flow)<br>`onlyARequestOfTheUserEndsAnError` (graph_flow) |  |
| **G10.** When a component takes its place | `aPlaceIsTakenOnlyWhenEachSenderHasAnObject` (graph_flow)<br>`aWaitForAnObjectHasThatSenderAsItsCause` (graph_flow)<br>`theFirstObjectOfASenderRestartsNoReader` (graph_flow)<br>`theNoticeGoesOnAlsoDuringAWaitForAnObject` (graph_flow) |  |

## What each check says

- `aBufferHoldsOnlyRecordsOfThePresentEpoch` (mcg and lcg). Every record in a buffer is of the present epoch of its component, and has the next number of its port. Run on 28 small graphs.
- `aBufferKeepsWhatAReaderHasNotProcessed` (mcg and lcg). A record leaves a buffer when every reader with a position has processed it, and not before. Run on 28 small graphs.
- `aChangeIsAcceptedOnlyWhenDiskHasIt` (lcg). A source answers "accepted" for a change only when `disk` has it. Run on 10 small graphs.
- `aChangeStopsInItsWay` (component_state). A change stops each component in its way, in the step that accepts the request. A removal with stop also stops each started component that takes input from the one that is removed. A stop that a person asks for, and a shutdown, drain. Run on 11 small graphs.
- `aComponentFinishesInItsTurn` (component_state). A component that is removed, or that takes input from one that is removed, is told to finish its work when it is its turn, and not before: no producer of it that is removed has work to finish then, and no component before it is on its way back to work. So a change that restarts it, replaces it or takes its resource does not stop it earlier, and neither does a person when it is removed itself. (A person can stop a component that stays in the graph at any time. A failure stops a component at once, and so do a change that says stop and a shutdown.) Run on 11 small graphs.
- `aComponentLoadsOnlyFromSendersThatCanGiveTheirState` (mcg and lcg). A component loads from its inputs only while each sender can give its state: the sender has its own starting data, has not failed, is not switched off and has not lost its place. Run on 28 small graphs.
- `aComponentThatDoesNotProcessHoldsNothingRead` (mcg and lcg). A component that does not process has given back what it read: its inside buffer is empty, and each position is at the record it must process next. Run on 28 small graphs.
- `aComponentThatFailedForItsErrorIsNamed` (graph_flow). A component that the graph has failed for its error is in error until a start request has made it Running again. While it is Failed, the list of what needs fixing names it, unless it is being removed: then it does not run again (P13). Run on 24 small graphs.
- `aComponentThatStartsAgainHasNothingLeft` (mcg and lcg). A component that starts again has nothing left: no step, no record in its buffers and no position. Run on 28 small graphs.
- `aComponentThatStopsAtOnceKeepsItsPlace` (graph_flow). It keeps its place on each of its inputs, as every reader that is stopped. So what it had not processed of a sender that stays is there when it runs again. Only a push of that sender can take the place (S3), or a new beginning of that sender (B7). After a push the component is in error, until a person ends that with a start, also while its switch is off: then it has no place, and begins again (G9). (A component that was still loading its starting data has processed nothing, and loads again when it runs: B2.) Run on 24 small graphs.
- `aComponentThatStopsAtOnceProcessesNothingMore` (graph_flow). A change that says stop ends the processing of a component at once. Until it runs again it processes no record, also none of a sender that the change removes. (When the user has switched it off meanwhile, it processes nothing either until the user starts it.) Run on 24 small graphs.
- `aComponentThatTheUserStoppedIsOff` (graph_flow). A stop has its effect at once, also while a drain runs. A component that is Running and whose last command was a stop has its switch off. Run on 24 small graphs.
- `aComponentWaitsOnlyAfterItProcessedWhatWasLoggedBefore` (mcg and lcg). A component begins to wait only when it has processed every record that was logged before the notice. Run on 28 small graphs.
- `aComponentWaitsOnlyWhileASenderIsNotNormal` (mcg and lcg). A component that waits under the single rule works again as soon as all its senders are normal. Run on 28 small graphs.
- `aComponentWithOneSenderThatWaitsHasNothingLeft` (mcg and lcg). The notice names the right Graph Time. A component with one sender that waits has nothing left in that sender's buffer: every record there was logged before the sender ceased. Run on 28 small graphs.
- `aComponentWithoutAnObjectHoldsNoPlace` (graph_flow). A component without an object has no position and has read nothing: no sender keeps a record for it. It is not in error (the error rule). Run on 24 small graphs.
- `aDrainProcessesAllThatWasLoggedBeforeItWasAsked` (mcg and lcg). A drain that ends by itself is over only when the component has processed all that was logged before it was asked for, and before a sender ceased. A stop, a start or a failure can end a drain earlier: this check says nothing about such a drain. Run on 28 small graphs.
- `aDrainRunsOnlyWhereThereIsSomethingToFinish` (mcg and lcg). A drain runs only in a component that has something to finish: it has its starting data and its place, and it does not wait for a sender. Run on 28 small graphs.
- `aDrainTakesOnlyWhatWaitedWhenItWasAsked` (mcg and lcg). A drain processes only what was logged before it was asked for. Run on 28 small graphs.
- `aGraphWithoutACycleGetsItsStartingData` (graph_flow). A graph without a cycle gets its starting data. Whenever every component is Running with its switch on, nothing needs fixing and nothing more can happen, every component has processed everything. Two components that read each other break this (`graph_flow_cycle`): each waits for the state of the other, and nothing names a cause. Run on 24 small graphs.
- `aLoadThatWasCutIsNotComplete` (mcg and lcg). A load is complete only when the component has pulled all of its starting data. A load that a failure or a stop of the component cut is not complete: the component starts it again. Run on 28 small graphs.
- `aNewObjectBeginsAgain` (graph_flow). A new object that has not processed yet has nothing of the object before it: no step, no record in its buffers and no position. Run on 24 small graphs.
- `aPausedComponentHoldsItsReaders` (graph_flow). A paused component holds its readers, also while it is being removed: it has still to finish what waits for it. So no reader processes what was logged after the pause. Run on 24 small graphs.
- `aPlaceIsTakenOnlyWhenEachSenderHasAnObject` (graph_flow). A component that does not load from its inputs takes its place on them only when each of its senders has an object. A component that loads from its inputs could never take it before: each sender must run to give its state (B2, A7). Run on 24 small graphs.
- `aProducerThatLeavesBlocksItsSubscribers` (component_state). A producer that leaves the graph blocks each component that takes input from it. From the moment its removal begins no such component is started, and none is Stopped, which means that it can start. When the producer has finished its work, none is active, apart from one that takes input from another producer that leaves and has work to finish, or that waits for one that is on its way back to work. This holds also while the removal waits for a clean-up that failed. Run on 11 small graphs.
- `aProducerThatLeavesFinishesFirst` (component_state). What is removed finishes from the producers to the components after them. The graph stops a started component for the sake of a removal only when it is removed or a producer of it is, and when each producer of it that is removed has finished: its `stop` has returned or has failed for good, or it had nothing to finish. Run on 11 small graphs.
- `aProducerThatLeavesStaysWhileItIsRead` (component_state). A component that is removed stays in the graph as long as a started component takes input from it, and the graph does not begin to dispose it for its removal before that. (Its object can be gone earlier. When it was being disposed for a replacement as its removal was accepted, that `dispose` goes on, and then the component waits in Pending.) Run on 11 small graphs.
- `aReactionIsGivenOnlyWhatDiskHas` (lcg). A reaction is given a record only when `disk` has it. It takes its position, and the state of a sender, only when `disk` has every step of that sender. Run on 10 small graphs.
- `aReaderFinishesTheOutputOfEachRemovedSender` (graph_flow). A component that takes input from components that are removed is told to finish after the last of them has ended, and it waits for none of them. So when it has finished itself, it has processed every record of each of them, and it has its place there. That holds for a component with several senders, and for a short cut. (This speaks of a component that works, or is paused, with its starting data and its place on each input when the removal of the sender begins. When it has begun to finish before that, what comes after that is lost. A sender that has ceased by itself, or after one that has, or that has still to load, holds it (S1): then it has processed what was logged before that, and the rest is lost. When a second sender ceases by itself while it waits, it goes on waiting, and has processed only what was logged before the first one ceased (S2). One that has ceased because of a removal does not hold it.) Run on 24 small graphs.
- `aReaderGetsAllThatARemovedSenderSent` (graph_flow). A sender that is removed with drain-then-stop finishes its work first, and what it sends until then reaches its reader. A reader that is Blocked behind a sender that has left the graph, or whose `stop` has failed for good, and that has kept its place, has processed every record of that sender, unless a change that says stop has stopped the reader. That holds also for a reader of a second sender that leaves too, or that has stopped because its own sender leaves. A second sender that stays and has ceased by itself, because a person has stopped it for example, or that has still to load, still holds the reader (S1). Then what the reader has not processed is lost with the sender that leaves. (This is stated where nothing else stops a reader.) Run on 3 small graphs.
- `aReaderGetsEachRecordOnceAndInOrder` (mcg and lcg). A reader gets each record of a port once and in order, from the position that its starting data gave. Run on 28 small graphs.
- `aReaderInErrorHasNoPlaceOnTheInputThatCausedIt` (mcg and lcg). A reader that is in error has no position on the input that caused the error, and the graph shows that input. The reader has lost its place there, or it has given up its load and has no starting data. Run on 28 small graphs.
- `aReaderIsNotTooSlowForARemovedSender` (graph_flow). A reader that was told to finish because its sender is removed is not too slow for that sender: the sender has ceased, so no push takes the place of the reader. (Stated where the one above is.) Run on 4 small graphs.
- `aReaderLosesItsPlaceOnlyForWhatDiskHas` (lcg). A push or a reduce drops only what `disk` has: no reader loses its place for a record that `disk` does not have. Run on 10 small graphs.
- `aReaderThatIsNotReadyHasNoPosition` (mcg and lcg). A component that has not started, or that still loads from a provider, has no position: nothing is kept for it. Run on 28 small graphs.
- `aReaderThatLoadsKeepsItsPosition` (mcg and lcg). A component that loads from its inputs has its position in each sender's buffer, and has processed nothing. Run on 28 small graphs.
- `aReaderThatProcessesIsCalledSlowBeforeAPushTakesItsPlace` (mcg and lcg). The graph has called a reader slow before a push takes its place while it processes. Run on 28 small graphs.
- `aRemovalIsInProgressUntilItEnds` (component_state). A removal comes to its end by itself: the graph is Changing as long as a component that is removed is in the graph, unless it waits for a clean-up that failed. So no component waits for its turn when nothing else can happen. Run on 11 small graphs.
- `aRemovalThatWaitsIsACauseForItsSubscribers` (component_state). While the removal of a producer waits for a clean-up that failed, that clean-up is a cause for each component in the graph that takes input from the producer and is not started. The list of what needs fixing has it and names the component as held back, and the request that fixes it is valid: clean up again. (A node that waits for its change waits for nothing else. A component that is started runs on for another producer that is removed, and nothing holds it back yet: P5.) Run on 11 small graphs.
- `aRemovedComponentFinishesWhatWaitsForIt` (graph_flow). A component that is removed finishes the records that wait for it. When it has finished, it has its place and has processed each record from before it was told to finish. (This speaks of a component that works, or is paused, with its starting data and its place on each input when its removal begins. What waits for one that is at rest or is starting then is lost, and so is what waits for one that the user has switched off. A sender that has ceased by itself holds it, as above.) Run on 24 small graphs.
- `aRequestForWhatIsAlreadySoChangesNothing` (component_state). A request for what is already so is valid: a start for a component that starts or runs, or that is at rest or not built yet and is to run already, and a stop for a component that is at rest or not built yet and is not to run. It calls no hook and changes nothing. A start for a component that is leaving the graph is not such a request, also while it runs on for its turn to finish: it will not run again. Run on 11 small graphs.
- `aRingOfAnyLengthIsACycle` (graph_topology). A ring is a cycle, whatever its length: the search follows a path as far as the graph has components. The property reads no state. Run on 1 small graphs.
- `aSenderNeverWaitsForAReader` (mcg and lcg). A sender never waits for a reader. A component that is normal and has a step to take can take it, whatever its readers do and however full its buffers are. Run on 28 small graphs.
- `aShutdownCallsAFailedCleanupAgain` (component_state). A shutdown calls each clean-up that had failed for good once more: a `stop`, a `dispose`, or the clean-up of a failed creation. A component whose removal was accepted is still told to erase its data. Run on 11 small graphs.
- `aStartOfAFailedComponentThatCannotStartIsRecorded` (component_state). A start request for a failed component that cannot start, because a producer of it is not in the graph or is leaving it, calls no hook and changes no other component. It ends the failure, and the component is to run and is Blocked. Run on 11 small graphs.
- `aWaitEndsWhenItsCauseIsFixed` (dependency_wait and graph_flow). Every wait ends once its cause is fixed. If the time comes from which every component is Running with its switch on, the time comes from which every component has processed everything. Run on 21 small graphs.
- `aWaitForAnObjectHasThatSenderAsItsCause` (graph_flow). The graph names the cause of a wait for an object. When nothing more can happen by itself and a component waits for the object of a sender, each sender without an object has a cause that the graph names. Run on 24 small graphs.
- `acceptedEntriesHaveNoFault` (graph_topology). No entry of the graph has a fault of its own, and the graph has no cycle, also after a removal. So the graph, validated as a definition on its own, is accepted while every plugin is installed. Run on 4 small graphs.
- `activeHasItsInputs` (component_state). A started component is to run, has no failure on record and has every input: each producer is in the graph and does not wait for its change, and every connection from it fits. Each producer is present, apart from two cases. As long as a producer that leaves the graph has work to finish, the component runs on, also when another one that leaves has finished. And so it does as long as a component before it is on its way back to work. Run on 11 small graphs.
- `afterANoticeOnlyEarlierRecordsAreProcessed` (mcg and lcg). After the notice a component processes only a record that was logged before that Graph Time. Run on 28 small graphs.
- `allTheRulesHold` (lcg). Every check that must hold in every state, together. They hold after a crash too: the graph that comes back from `disk` is a whole graph, never a half. Run on 10 small graphs.
- `answerMatchesTheGraph` (graph_topology). The answer of validation is what then happened. An accepted change gives the proposed graph, and the graph's findings are the earlier ones without those the answer cleared and with those it made. A refused change changes nothing (T1). Run on 4 small graphs.
- `blockedWaitsForInput` (component_state). Blocked means that the component did not fail and waits for a producer that is not present (not in the graph, or leaving it), or for a connection that does not fit. Run on 11 small graphs.
- `callNamesTheStateBefore` (component_state). The graph calls a hook in the state that the component is in. The state that a call names is the state of the component before the step. So `hooksOnlyWhereValid` speaks of the state that the component was in: `resume` is not called while `pause` has not returned. Run on 11 small graphs.
- `cannotBeBuiltIsPending` (dependency_wait). A component that cannot be built is Pending. Run on 4 small graphs.
- `cannotStartIsBlocked` (dependency_wait). A component that cannot start is Blocked. Run on 4 small graphs.
- `causeIsOwnOrAbsentProducerOrHeldResource` (component_state). A cause is at the component itself, at a producer of it that is not present, or at a component that holds the resource which the component waits for. A producer that is not in the graph is a cause for that, and so is one whose node waits for its change. A producer that is leaving the graph is a cause only for a clean-up that failed. Any other producer in the graph is never a cause, whatever its state: not a producer that has failed, has stopped or is not built. A component that takes input from it is never a cause through that connection: it is one only while it holds the resource that the component waits for. Run on 11 small graphs.
- `claimsAtSitesOfTheKind` (graph_topology). A claim is at the component, or at a slot that the kind has. Run on 2 small graphs.
- `connectionsJoinOutputToInput` (graph_topology). What can connect to what: a connection that can be bound joins an output port of the producer to an input port of the subscriber, of one port kind. Run on 2 small graphs.
- `creationFailedAfterItsCleanup` (component_state). The clean-up of a failed creation comes first. When the graph calls `dispose` for a half-built object, the component is still in Creating, and it is CreationFailed only after that `dispose` has returned. Run on 11 small graphs.
- `damagedObjectNeverStarted` (component_state). A damaged object is never started again: it is stopped, then it waits in Failed for its dispose. Run on 11 small graphs.
- `dataFlowsOnlyThroughARunningComponent` (graph_flow). The flow is as the states say. The switch of the flow is on exactly in a component that is Running and that the user has on. A drain runs only in a component that is Running, or whose `stop` has not returned. So a component that is at rest in any other state processes nothing, and a `stop` with a drain returns only after the drain. Run on 24 small graphs.
- `declarationsWithinKindLists` (graph_topology). An instance's claims lie within its kind's lists, and the lists do not overlap (capabilities.md, "A kind's four lists"). Run on 2 small graphs.
- `diskIsNeverMoreThanAheadStepsBehind` (lcg). `disk` is never more than AHEAD steps behind the graph. Run on 10 small graphs.
- `documentedTransitions` (component_state). A component moves only along the documented transitions. Run on 11 small graphs.
- `entriesFollowTheirKind` (graph_topology). Every entry of the graph follows its kind. Its setting exists. The kind has each slot that it binds, and each required slot is bound. The kind has each input port that it connects. The host gives what only the host can give. Run on 4 small graphs.
- `entryHoldsBackWhatWaits` (component_state). Every entry of the list holds back at least one component of the graph, and the component that has the problem is among them when it is in the graph. Run on 11 small graphs.
- `everyFindingIsInTheList` (dependency_wait). Every component with a finding is held back by an entry of the list of what needs fixing. Run on 4 small graphs.
- `everyGroupHasAFirst` (graph_topology). No group of components reads only itself in a circle: in every group there is a component that reads no component of the group. Run on 2 small graphs.
- `everyPositionIsInsideItsBuffer` (mcg and lcg). The position of a reader is inside the buffer: not before its oldest record and not after its end. Run on 28 small graphs.
- `everyRemovalEnds` (component_state). Every removal ends. A removed component leaves the graph, unless a clean-up failed more often than the graph tries it again. Run on 10 small graphs.
- `everyShutdownEnds` (component_state). Every shutdown ends. After a shutdown each component comes to have no object and nothing in progress, unless a clean-up failed more often than the graph tries it again. Run on 8 small graphs.
- `everyStopReturns` (component_state and graph_flow). Every stop returns. A component whose `stop` is running leaves Stopping, or its `stop` has failed and it waits for a request. So every drain that a stop began ends. Run on 30 small graphs.
- `everyWaitHasACauseThatTheGraphNames` (graph_flow). The graph names why. When nothing more can happen by itself, each component has processed everything, or a component at or before it has a cause that the graph names. Run on 24 small graphs.
- `everyWaitIsExplained` (component_state). What needs fixing. When nothing is in progress, every component of the graph that does not run has a cause: no component waits without a reason that the graph can state. Run on 11 small graphs.
- `failureIsShown` (component_state). A failure is on record exactly in the failed states, and while the stop, the dispose or the clean-up of a creation that follows it is in progress. Run on 11 small graphs.
- `findingChangesOnlyWithItsParts` (graph_topology). A finding comes and goes only with a change of the component that it is at or of a part that it names. Run on 4 small graphs.
- `findingNamesOnlyWhatIsMissing` (graph_topology). What a finding says is missing is really missing. The producer does not have the output port, of the kind of the input port. The resource does not provide the capability, and a slot that is bound to it requires it. The scope does not give the capability, and the component requires it. Run on 3 small graphs.
- `findingSaysWhatIsWrong` (graph_topology). A finding says what is wrong. An absent part is named and is absent. A part that does not fit is named and is present, and the finding says what it must provide. Run on 4 small graphs.
- `fixIsAValidRequest` (component_state). The request that fixes a problem is valid in the state of the component that has the problem. A creation is requested again once the resource is there. A start request for a failed component is valid whether its producers are present or not: it ends the failure. Run on 11 small graphs.
- `graphCountsItsRetries` (component_state). The graph counts its own retries of a failed start and of a failed creation. While no request was made, only the graph starts a Failed component or creates again, so the count is then more than zero. Run on 11 small graphs.
- `heldResourceHasAFix` (component_state). A component that waits for the resource to be released does not wait without end: while nothing is in progress, a component that holds the resource has a problem that a request fixes, and that request is valid. Run on 3 small graphs.
- `hooksOnlyWhereValid` (component_state). The graph calls a hook only in a state where that hook is valid. Run on 11 small graphs.
- `inTheEndTheWorkIsDone` (mcg and lcg). The same as a statement about time: in the end the work is done and `disk` has it, after a crash too. Run on 23 small graphs.
- `initializationFailureOnlyFromCreating` (component_state). A dispose with `DisposeReason::InitializationFailure` is the clean-up of a failed creation, and nothing else is. Run on 11 small graphs.
- `lifecycleInputsMatchTheDefinition` (dependency_wait). The constants of the lifecycle model are what `graph_topology` finds for the definition. Run on 4 small graphs.
- `listAndFindingsAgree` (dependency_wait). The lifecycle's list and the findings name the same problem. Run on 4 small graphs.
- `listNamesEveryWait` (graph_topology). The list of what needs fixing leaves out no component that waits, and has none that does not. It has a finding that holds the build of a component exactly when the component cannot be built, and one that holds its start exactly when it cannot start. Run on 4 small graphs.
- `missingPluginHoldsOnlyItsKind` (graph_topology). A missing plugin holds the build of the components of its kind, and of no other component. Run on 1 small graphs.
- `namesAreUnique` (graph_topology). Every part of the graph has a name of its own. Run on 2 small graphs.
- `needsFixingMatchesTheStates` (component_state). The list of what needs fixing is empty exactly when no component is in a state that only a person or a change from outside can end. The two sides are stated apart: one from the causes, one from the states. Run on 11 small graphs.
- `noAcceptedChangeIsTakenBack` (lcg). A crash takes back no change that was answered "accepted". Run on 10 small graphs.
- `noBufferIsOverItsSize` (mcg and lcg). A buffer never holds more than its size, also after its component made it smaller. Run on 28 small graphs.
- `noComponentIsInError` (mcg). No component is in error. This holds only where no reader can lose its place by a push or a reduce: every buffer has room for all the records, or its component makes it larger before each push that would take a place. There a component that fails goes on from where it was. On the other graphs it is a witness. Run on 3 small graphs.
- `noComponentRestartsCompletely` (mcg). No component restarts completely. This holds where no person starts a component: the graph never starts a component that is in error again by itself. Where a person does, it is a witness. Run on 4 small graphs.
- `noCycle` (graph_topology). The connections of the graph have no cycle. Run on 2 small graphs.
- `noDrainIsStuck` (graph_flow). No drain is stuck. Whenever no step of the data can be taken, no `stop` still waits for its drain: the drain is over, and `stop` can return. Run on 24 small graphs.
- `noEntryAppliedWithoutItsPlugin` (graph_topology). No entry enters the graph, and none is updated, while the plugin of its kind is not installed. Run on 1 small graphs.
- `noRecordIsLate` (mcg). No record is counted late. This holds only where every reader gets its records in the order of their Source Times. On the other graphs it is a witness. Run on 1 small graphs.
- `noRecordWaitsLongerThanItsWindow` (mcg and lcg). No record that the join can take waits for a sender that lags longer than its window, in which the join worked. Run on 28 small graphs.
- `noSilentWait` (graph_topology). No component waits without a finding, and no finding is at a component that has what it needs. A component can be built exactly when it has no finding that holds its build, and it can start exactly when it has no finding that holds its start. Run on 5 small graphs.
- `noStartOrStopAfterFailedCreation` (component_state). A request is valid only in the states that are documented for it. After a failed creation no start request and no stop request is valid: the request is "create again". Run on 11 small graphs.
- `noStartOrStopWhileItStops` (component_state). A start that comes while a stop is under way asks for something that is not so: the component drains and stops. No start request and no stop request is valid before that `stop` has returned, and none is while the component is disposed. Run on 11 small graphs.
- `noStartWithoutTheParts` (dependency_wait). A component that cannot be built does not start or run. Run on 4 small graphs.
- `noUpdateDuringARemoval` (component_state). No update in front of a removal. As long as a component works for a removal with drain-then-stop, no change stops it or a component before it for an update, and none gives one of them a new object or adds one before it, in whatever way that change stops components. The graph takes no new object of one before it either, also when it had begun to build it before the removal. So what is removed, and what reads it, finishes with the objects that are there. An update at any other place goes on. Run on 11 small graphs.
- `nothingIsTakenFromASenderThatIsGivenUp` (graph_flow). Nothing more is taken from a component whose removal waits because its `stop` has failed for good: it processes no more. Run on 24 small graphs.
- `nothingToFixRunsWhatItCan` (component_state). Progress. When the graph is Settled and nothing needs fixing, every component that is to run is Running, unless it, or a producer it takes input from, waits for its change. Whether a producer is to run, and whether it runs, makes no difference. Run on 11 small graphs.
- `oneChangeDisturbsOnlyWhatReadsIt` (graph_flow). One change disturbs only what reads the changed component. After one request, one failure or one command, one of the components that begin their output again is first, and each other one reads it, at once or through others. No component above it and none beside it begins again. (The removal of a resource that two components were built with changes two components, and so does a change that removes two which do not read each other.) Run on 24 small graphs.
- `oneStepChangesOneComponent` (component_state). One step changes one component. A step changes the state of at most one component, apart from the record of whether a component that is not started can start (Stopped or Blocked). The exceptions are the step in which a component that is removed has finished its work, or is removed with stop, which also stops started components that take input from it and changes no other (P5), the request of one change that removes several components, which stops only them and started components that take input from them (P5), the step in which a component is back at work or is not on its way any more, which stops the components that waited for that and whose turn to finish it is then (P5), the removal of the resource (P6) and a shutdown (P14). So what one component does, its failure included, changes the state of no other component that is not stopped for a removal anyway. Run on 11 small graphs.
- `onlyAChangeOfAHostFailsAtRest` (component_state). Only a change of a host makes a component at rest Failed. The table has that change of state, and no step of this model makes it: here a component is Failed only from Stopping. Run on 11 small graphs.
- `onlyAFailureAborts` (component_state). A stop after a failure is an abort, and so is a stop by a change that says stop. Every other stop is a drain: the component finishes its work. So a component whose producer is removed with drain-then-stop finishes its work. (Until decision 109 a change had no way to say stop, and only a failure aborted. The property has its name from then. It compares a call with what is on record at the component. That only a change which says stop puts an abort on record, and no person and no shutdown, is what the two properties after it say.) Run on 11 small graphs.
- `onlyANormalComponentHandlesData` (mcg and lcg). Only a component that is normal handles data: switched on, with its starting data, not failed, not waiting, and with its place on every input. Run on 28 small graphs.
- `onlyAPendingNodeWaitsForItsChange` (component_state). Only a node whose object is not built waits for its change: the graph takes no step for it by itself. Run on 11 small graphs.
- `onlyAReaderThatProcessesIsCalledSlow` (mcg and lcg). The graph calls a reader slow only when it processes. A reader that waits for another sender, loads, is stopped or has failed is not called slow. Run on 28 small graphs.
- `onlyARequestOfTheUserEndsAnError` (graph_flow). The graph never starts a component that is in error again by itself. An error ends with a start only after a request of the user: the flow has counted no more such starts than the user has made requests. Run on 24 small graphs.
- `onlyAStopOfAChangeAborts` (component_state). Only a change that says stop makes a `stop` end the work at once without a failure, and that ends with the `stop`. Run on 11 small graphs.
- `onlyStepsOfTheStates` (graph_flow). Each step of a state is a step of `component_state`, or the failure of a component that is in error (G9). Run on 1 small graphs.
- `pluginChangeKeepsTheDefinition` (graph_topology). A plugin that goes away or returns is never refused, and it changes no entry and no resource of the graph. Run on 1 small graphs.
- `refusedChangeChangesNothing` (graph_topology). A refused change changes nothing. Run on 4 small graphs.
- `refusedOnlyForARealFault` (graph_topology). A change is refused only for a fault that T1 lists, and the entry really has each fault that the answer gives for it. So a part that is absent, or that does not fit, is never the reason. Run on 3 small graphs.
- `refusedOnlyForItsOwnEntry` (graph_topology). A change is refused only when the entry that it applies has a fault. The answer also names the other components of a cycle that the entry closes. A change of a resource is never refused. Run on 4 small graphs.
- `removalErasesSavedState` (component_state). The removal of a component erases its saved state: nothing is kept for a component that is not in the graph. Run on 11 small graphs.
- `removalNeverRefused` (graph_topology). A removal is never refused. Run on 4 small graphs.
- `resourceOutlivesObjects` (component_state). The resource outlives every object built with it. Run on 11 small graphs.
- `retiringNeverActive` (component_state). A component whose dispose is wanted is not started. The one exception is a component that is removed and that waits for its turn to finish: a producer of it that is removed too has work to finish, or a component before it is on its way back to work. Run on 11 small graphs.
- `retriesWithinLimit` (component_state). The graph's own retries stay within the limit, and a clean-up waits for a request only when its retries are used up. Run on 11 small graphs.
- `rolesConnectTheRightWay` (graph_topology). A source has no producer. A reaction has no subscriber that can be bound. Run on 2 small graphs.
- `rolesHaveTheirPorts` (graph_topology). `validate_role`: the ports of each role. Run on 2 small graphs.
- `satisfiedHasAllItRequires` (graph_topology). A component that waits for nothing has everything it requires: each input has its producer, with the output port of the kind of the input port, each required slot has a resource that provides what the slot requires, and the scope provides what the component requires of it. Run on 4 small graphs.
- `savedStateKeptUntilRemoval` (component_state). A component's saved state is kept through every stop, failure, replacement and shutdown: only the removal of its node erases it. Run on 11 small graphs.
- `scopeIsWhatHostAndResourcesGive` (graph_topology). A component is matched against what its scope really gives. For each capability that it requires of its scope, it has a finding exactly when neither the host nor a resource of the graph gives it. Run on 4 small graphs.
- `shutdownLeavesNoObject` (component_state). After a shutdown, once nothing is in progress, no object is left, apart from one whose clean-up waits for a retry request. Run on 11 small graphs.
- `startRequestCountsFromZero` (component_state). A start request starts the retry count again. The graph used up its retries before any request was made, and the component is Failed. When the first request starts it again, the count is zero. Run on 1 small graphs.
- `startedHasNoCause` (component_state). A component that is started has no cause, so no entry of the list holds it back. A problem in one part of the graph says nothing about a part that runs. Run on 11 small graphs.
- `stateMatchesObject` (component_state). The state says whether an initialized object exists. Run on 11 small graphs.
- `stopReturnsOnlyAfterTheDrain` (graph_flow). `stop` returns only after the drain: a component that left Stopping in the last step of a state does not drain any more. Run on 24 small graphs.
- `stoppedCanStart` (component_state). Stopped means that the component can start: its object can be used, no failure is on record, every producer it takes input from is present and every connection from them fits. Run on 11 small graphs.
- `stoppingCallsStop` (component_state). A component goes to Stopping only in a step that calls its `stop`. So a failure of a started component calls `stop` at once. Run on 11 small graphs.
- `theCountOfLateRecordsIsRight` (mcg). The count of late records is right. A `big-orders` that has processed all five records got the third change after the second on both ports: two late records. An `audit` that has processed both records of port 1 got the third change after the first: one late record. Run on 1 small graphs.
- `theFirstObjectOfASenderRestartsNoReader` (graph_flow). The first object of a component restarts no reader: before it, no reader has a place on the component, so none has a place to lose. Run on 24 small graphs.
- `theFlowNeverStopsByItself` (graph_flow). The flow never stops by itself. Whenever nothing more can happen in the flow by itself, no drain is still running, and each component has processed everything or has, at or before it, a component whose flow is not on. Run on 24 small graphs.
- `theGraphComesToRest` (graph_flow). The graph comes to rest. Whatever the user does, the time comes when nothing is in progress, or a paused component waits for a request. Run on 23 small graphs.
- `theGraphKnowsWhenAComponentCeased` (mcg and lcg). The graph has the Graph Time at which each component ceased processing: a component that is switched off, has failed, has not its starting data, waits, has lost its place or is in error. It has none for any other component. Run on 28 small graphs.
- `theGraphNeverStartsAComponentThatIsInError` (mcg and lcg). The graph never starts a component that is in error: it has no step to take by itself. Run on 28 small graphs.
- `theGraphSettles` (component_state and dependency_wait). The graph settles on a definition: whatever is absent, the time comes when nothing is in progress, or a paused component waits for a request. Run on 14 small graphs.
- `theInsideBufferKeepsTheOrderOfEachPort` (mcg and lcg). The inside buffer holds the next records of each IN port, in the order of that port. Run on 28 small graphs.
- `theJoinKeepsTheOrderOfEachSender` (mcg and lcg). The join keeps the order of each sender, also over two ports of that sender. Run on 28 small graphs.
- `theJoinTakesTheEarliestSourceTime` (mcg and lcg). Of the next records of its senders, the join takes the one with the earliest Source Time. Run on 28 small graphs.
- `theJoinWaitsItsWindowForASenderThatLags` (mcg and lcg). The join takes a record while another sender lags only after one of the records that it can take has been there for its window, in which the join worked. Run on 28 small graphs.
- `theLineOfWritesHoldsEveryStepInOrder` (lcg). The line of writes holds, in order, every step that `disk` does not have yet. Its last step is the graph as it is now: the same steps, epochs, switches, buffer ends and buffer sizes, the same readers in error, and for each component that has its starting data the same positions. Run on 10 small graphs.
- `theNoticeGoesOnAlsoDuringAWaitForAnObject` (graph_flow). The notice goes on down the graph, also while a component waits for the object of a sender. The check of `mcg` with this name says nothing about such a moment: there a component that can begin is busy. Run on 24 small graphs.
- `theNoticeGoesOnDownTheGraph` (mcg and lcg). The notice goes on down the graph: whenever nothing more can happen by itself, each reader of a component that has ceased processing has ceased too. Run on 28 small graphs.
- `theRestartOfTheProcessEndsEveryError` (mcg). After the restart of the process, and before any push, no component is in error. Run on 1 small graphs.
- `theRulesOfTheFlowHold` (graph_flow). Every rule of `mcg` that is a rule of both graphs holds, with the states of `component_state` in the place of the commands and the failures of `mcg`. Run on 25 small graphs.
- `theRulesOfTheStatesHold` (graph_flow). Every property of `component_state` holds while data flows. Run on 25 small graphs.
- `theSwitchIsTheUsers` (graph_flow). The switch of a component is the user's. Only a command changes it: no state, no failure and no stop sets it. Run on 24 small graphs.
- `timePassesWhileARecordIsYoung` (mcg and lcg). Time passes for a record from its arrival: a tick can come while a record in a buffer is younger than the window, also while its reader is in a step. Run on 28 small graphs.
- `whatLeavesNeedsOnlyItsCleanUp` (component_state). The list names a component that is being removed for nothing but its clean-up that failed, and it names nothing that only such a component needs. Run on 11 small graphs.
- `whenNothingMoreCanHappenTheWorkIsDone` (mcg and lcg). Whenever nothing more can happen by itself, `disk` has every step, every change that a source pushed is answered "accepted", every source whose switch is on has pushed all its changes, and every component whose whole upstream is switched on has its starting data and has processed everything. No drain is still running. Run on 28 small graphs.

## What the small graphs are shown to do

Each line is a thing that a model can do. A check that says it never happens is expected to fail, and does.

- component_state, `component_state_pair`: a failed component whose producer is not in the graph is started: it is to run and is Blocked
- component_state, `component_state_pair`: the `stop` of a producer that is removed has returned, and the component after it is told to finish
- component_state, `component_state_pair`: a producer that is not started is removed, and the component after it is told to finish in that step
- component_state, `component_state_pair`: the `stop` of a producer that is removed has failed for good, and the component after it is told to finish
- component_state, `component_state_pair`: the clean-up of a component that is removed has failed for good, and a change restarts or replaces the other one
- component_state, `component_state_pair`: a producer that is removed finishes its work, and the component after it runs on
- component_state, `component_state_pair`: the `stop` of the producer failed and is tried again, and the component after it runs on
- component_state, `component_state_pair`: a component waits for a producer that is not in the graph
- component_state, `component_state_pair`: a producer is Running while the component that takes input from it has failed
- component_state, `component_state_pair`: a node waits for its change, the graph is Settled and nothing needs fixing
- component_state, `component_state_pair`: a component is Blocked behind a producer that waits for its change
- component_state, `component_state_pair`: the component after a producer is Running before the producer was built
- component_state, `component_state_pair`: the producer was stopped by request and the component after it is Running; the graph is Settled and nothing needs fixing
- component_state, `component_state_pair`: the producer has failed and the component after it is Running
- component_state, `component_state_pair`: a start request before the object is built records that the component is to run
- component_state, `component_state_pair`: a stop request before the object is built records that the component is not to run
- component_state, `component_state_pair`: a stop request for a failed component with a damaged object replaces the object
- component_state, `component_state_pair`: the clean-up of a failed creation fails as often as the limit allows and waits for a request
- component_state, `component_state_pair`: the `stop` of a producer that is removed has failed for good, the component after it is Blocked, and the list names the clean-up of the producer
- component_state, `component_state_pair`: a start request for a component that runs is answered, and nothing happens
- component_state, `component_state_pair`: the same for a component that starts
- component_state, `component_state_pair`: the same for a component that is not built yet and is to run already
- component_state, `component_state_pair`: a stop request for a component that is Stopped and is not to run is answered, and nothing happens
- component_state, `component_state_pair`: the same for a component that is Blocked
- component_state, `component_state_pair`: the same for a component that is not built yet
- component_state, `component_state_pair`: a component is added, and then no step is taken
- component_state, `component_state_chain`: a start request for a component that is Blocked and is to run already is answered, and nothing happens
- component_state, `component_state_chain`: `orders` is removed and its `stop` fails for good: `big-orders` is Blocked, and `email` is not held back
- component_state, `component_state_chain`: one component of the chain has failed, the failure holds back that component only, and the others are Running
- component_state, `component_state_chain`: a component is Running behind a producer that was stopped by request, and nothing needs fixing
- component_state, `component_state_fan_in`: `left` and `right` are removed, `left` has finished, and `joined` runs on for `right`
- component_state, `component_state_fan_in`: the same when `right` is removed by a later change, while `left` still finishes
- component_state, `component_state_fan_in`: `left` is stopped for an update, then `right` is removed and has finished, and `joined` runs on until `left` is back
- component_state, `component_state_fan_in`: one producer is not in the graph, the subscriber is Blocked and the list names that producer, and the other producer is Running
- component_state, `component_state_short_cut`: `orders` and `big-orders` are removed, `orders` has finished, `big-orders` finishes now, and `joined` runs on
- component_state, `component_state_short_cut`: `big-orders` is removed and runs on, because `orders` has not finished
- component_state, `component_state_retries`: a stop request for a started component records that the component is not to run
- component_state, `component_state_resource`: the producer waits in Pending for the resource, and the component after it stays Running
- component_state, `component_state_ways`: a change that says stop removes `orders`: `orders` and `big-orders` stop at once
- component_state, `component_state_ways`: the same while `orders` is at rest or not built
- component_state, `component_state_ways`: `orders` drains for an earlier request and goes on with that, and `big-orders` stops at once
- component_state, `component_state_ways`: that `stop` fails, and the graph calls it again in the same way
- component_state, `component_state_ways`: with drain-then-stop `big-orders` runs on while `orders` finishes its work
- component_state, `component_state_ways`: then `big-orders` drains and stops
- component_state, `component_state_ways_short_cut`: two changes remove `orders` and `big-orders`, `orders` has finished, and `joined` runs on for `big-orders`
- component_state, `component_state_ways_short_cut`: `orders` is removed with drain-then-stop and finishes, and a later change that says stop stops `big-orders` and `joined` at once
- component_state, `component_state_shared`: the subscriber's clean-up waits for a person, the producer waits in Pending for the resource, and the list of what needs fixing names the subscriber's clean-up as what holds the producer back
- component_state, `component_state_shared`: the clean-up is requested again, and the graph then releases the resource
- component_state, `component_state_misfit`: a component whose connection does not fit never holds back its producer
- component_state, `component_state_apart`: one component finishes its work for its removal, and the other one is stopped for an update
- component_state, `component_state_apart`: one component has failed and the other, which has no connection to it, is Running
- graph_topology, `graph_topology_chain`: a persistent query waits while its store does not provide `persistence`
- graph_topology, `graph_topology_chain`: any part can be removed, and the components that named it wait
- graph_topology, `graph_topology_chain`: the update of a store is accepted, and a component that waited for nothing now waits; the answer to the update lists the finding
- graph_topology, `graph_topology_chain`: a change of the part that a finding names clears it
- graph_topology, `graph_topology_chain`: a change of the component that waits clears its finding
- graph_topology, `graph_topology_chain`: a whole definition is accepted with a component that waits, and its validation lists the finding
- graph_topology, `graph_topology_scope`: an identity provider is added, and the reaction that waited for `identity` waits for nothing
- graph_topology, `graph_topology_scope`: any part can be removed, and the components that named it wait
- graph_topology, `graph_topology_shapes`: a query waits while the component that it names as its producer has no data output
- graph_topology, `graph_topology_shapes`: a component that waits for a producer does not decide what that producer may be; a connection that names an output port of the wrong kind is accepted while its producer is absent, and when the producer is added, the addition is accepted and the subscriber waits for a new reason
- graph_topology, `graph_topology_plugin`: a plugin goes away after its component was accepted, and the component waits with a finding that names the kind
- graph_topology, `graph_topology_plugin`: the plugin returns, and the component that waited for it waits for nothing
- graph_topology, `graph_topology_plugin`: a component of another kind waits for nothing while the plugin is missing
- graph_topology, `graph_topology_plugin`: a new entry is refused while the plugin of its kind is not installed
- graph_topology, `graph_topology_plugin`: an update of an entry that the graph has is refused while its plugin is missing
- graph_topology, `graph_topology_plugin`: an entry that the graph has is applied again as it is while its plugin is missing, and the change is accepted
- graph_topology, `graph_topology_plugin`: the stored graph, validated as a new definition, is refused while a plugin is missing
- graph_topology, `graph_topology_law`: a source that requires stable IDs waits for nothing on a host that provides `configurationPersistence` and does not name stable IDs
- graph_topology, `graph_topology_law`: an entry with a slot that its kind does not have is refused, also when no required slot is unbound
- dependency_wait, `dependency_wait_store`: `big-orders` is Pending without the store, and `email` is Running
- dependency_wait, `dependency_wait_store`: the store is there again, and no step is taken
- dependency_wait, `dependency_wait_shared`: the producer waits for the store that its subscriber still holds
- mcg, `fanout`: `orders` goes on at its full buffer, and a reader that is slower is in error
- mcg, `fanout`: `audit` processes and is at the oldest record of the full buffer of `orders`
- mcg, `fanout`: `email` waits because `big-orders` is in error
- mcg, `fanout`: `email` waits because `big-orders` is in error
- mcg, `fanout`: `orders` does not wait for a reader that still loads, and that reader is in error
- mcg, `fanout`: a reader gets its streams after `orders` has pushed
- mcg, `fanin`: `right` goes on, and `joined` loses its place in the buffer of `right`
- mcg, `fanin`: a person starts `joined`, and it restarts completely
- mcg, `fanin`: `email` restarts completely because `joined` did
- mcg, `fanin`: the join of `joined` waits for the sender that lags
- mcg, `fanin`: a record of one sender comes after a later record of the other
- mcg, `diamond`: `rush-orders` goes on, and `all-orders` loses its place in the buffer of `rush-orders`
- mcg, `diamond`: `rush-orders` sends the second change of `orders` before `big-orders` sends the first, and the first is late at `all-orders`
- mcg, `three_starts`: a reader starts after `orders` has pushed
- mcg, `switch_stop`: `big-orders` is stopped, `orders` goes on, and `big-orders` is in error
- mcg, `switch_stop`: a person starts `big-orders`, it restarts completely, and then `email`
- mcg, `switch_drain`: `big-orders` drains
- mcg, `switch_drain`: a record that `orders` pushed after the drain was asked for stays in the buffer
- mcg, `switch_drain`: `orders` is switched off, `big-orders` waits, and `email` waits because `big-orders` waits
- mcg, `late_start`: `email` starts after `big-orders` has pushed
- mcg, `failure_chain`: `big-orders` fails, `orders` goes on, and `big-orders` is in error
- mcg, `failure_chain`: a person starts `big-orders`, it restarts completely, and then `email`
- mcg, `failure_keeps_place`: a reader is at the oldest record of a full buffer before the last change is pushed
- mcg, `process_restart`: `orders` goes on, and `big-orders` is in error
- mcg, `process_restart`: a component is in error, and the process can restart
- mcg, `two_ports`: `big-orders` keeps up and processes all five records
- mcg, `two_ports`: the join keeps the order of `orders`, so its third change is late
- mcg, `two_ports`: `orders` sends nothing to port 1 in its second step
- mcg, `two_ports`: a reader loses its place on one port of `orders`, and is in error
- mcg, `fanin_switch`: `left` is stopped, `joined` waits, and a later record of `right` stays in the buffer
- mcg, `fanin_switch`: `joined` waits for `left` and is at the oldest record of the full buffer of `right`, and the graph does not call it slow
- mcg, `fanin_switch`: `joined` waits for `left`, `right` goes on, and `joined` is in error
- mcg, `fanin_drain`: a record that came after the drain was asked for stays in the buffer
- mcg, `empty_middle`: `big-orders` is in error, a person starts it, and it starts empty again
- mcg, `provider_middle`: `big-orders` is in error, a person starts it, and it loads from its provider again
- mcg, `grow_before_push`: `orders` makes its buffer larger before a push
- mcg, `resize`: a component changes the size of a buffer
- mcg, `resize`: a buffer is made smaller, and a reader is in error
- mcg, `reduce`: a reduce leaves the buffer over its size, the oldest records go, and the reader that had not processed them is in error
- mcg, `reduce`: a person starts the reader that the reduce moved off, and it restarts completely
- lcg, `logged_chain`: a step waits because `disk` is one step behind
- lcg, `logged_chain`: `email` is not given a record that `disk` does not have yet
- lcg, `logged_chain`: a crash takes back the step that `disk` did not have
- lcg, `logged_fanout`: `orders` goes on at its full buffer, and a reader that is slower is in error
- lcg, `logged_fanout`: `email` waits because `big-orders` is in error
- lcg, `logged_starts`: a crash takes a step back
- lcg, `logged_switch`: `email` drains while `big-orders` is in error
- lcg, `logged_switch`: `big-orders` is stopped, `orders` goes on, and `big-orders` loses its place and is in error
- lcg, `logged_failure`: `big-orders` is in error, a person starts it, and it restarts completely
- lcg, `logged_resize`: a component makes a buffer smaller
- lcg, `logged_resize`: a buffer is made smaller, and a reader is in error
- lcg, `logged_resize`: a crash takes back the change of size that `disk` did not have
- lcg, `logged_reaction_behind`: `orders` waits for `disk` before its second push
- lcg, `logged_reaction_behind`: `email` is slow, and it loses its place for a record that `disk` has
- lcg, `logged_reduce_behind`: `orders` waits for `disk` before it makes its buffer smaller
- lcg, `logged_reduce_behind`: the buffer is made smaller, and `email` loses its place for a record that `disk` has
- graph_flow, `graph_flow_start`: the components are added, and then no step is taken
- graph_flow, `graph_flow_start`: `big-orders` is Running before `orders` is built
- graph_flow, `graph_flow_start`: `big-orders` is Running and its switch is off
- graph_flow, `graph_flow_start`: the start command comes before `big-orders` is Running, and has its effect when it is
- graph_flow, `graph_flow_start`: both are Running and `big-orders` has processed every change
- graph_flow, `graph_flow_start`: the switch of `big-orders` is off, `orders` goes on, and the graph fails `big-orders`
- graph_flow, `graph_flow_stop`: `orders` is stopped by request, and `big-orders` is Running and waits
- graph_flow, `graph_flow_stop`: `orders` is started again, and `big-orders` goes on by itself
- graph_flow, `graph_flow_stop`: `big-orders` finishes its work while its `stop` has not returned
- graph_flow, `graph_flow_stop`: `big-orders` has not processed everything, and the graph names `orders`, which is not to run
- graph_flow, `graph_flow_drain_stop`: `big-orders` drains, the user stops it, and a record from before the drain is still to process
- graph_flow, `graph_flow_failure`: `orders` has failed, and `big-orders` is Running and waits
- graph_flow, `graph_flow_failure`: the failed component is started again, and the work is done
- graph_flow, `graph_flow_failure`: `big-orders` is too slow and is Failed, the user starts it, it starts completely, and the work is done
- graph_flow, `graph_flow_stop_failure`: a component fails, the user stops and starts a component, and the whole work is done
- graph_flow, `graph_flow_remove`: `orders` left the graph, and `big-orders` finished its output and is Blocked
- graph_flow, `graph_flow_remove`: `big-orders` left the graph, and `orders` pushes all its changes
- graph_flow, `graph_flow_remove`: `orders` has a new object, and `big-orders` restarts completely
- graph_flow, `graph_flow_remove`: `orders` waits in Pending for the resource, and `big-orders` is Running and waits
- graph_flow, `graph_flow_remove`: `orders` waits in Pending for the resource and has no object, and `big-orders` is Running, has no place and waits
- graph_flow, `graph_flow_remove`: `big-orders` is Running first, `orders` gets its first object, and `big-orders` takes its place
- graph_flow, `graph_flow_pause`: `big-orders` is paused, an order waits for it, and it processes that order when it is removed
- graph_flow, `graph_flow_pause`: `big-orders` is switched off and removed, and the order that waits for it is lost
- graph_flow, `graph_flow_pause_chain`: `big-orders` is paused with a change to process, and one change removes it and `orders`
- graph_flow, `graph_flow_remove_retry`: `big-orders` finishes the change of the first `orders` while the next one is built
- graph_flow, `graph_flow_chain`: `orders` left the graph, `big-orders` is Blocked and names it, and `email` is Running and has `big-orders` as its cause
- graph_flow, `graph_flow_chain`: the restart goes on down the chain
- graph_flow, `graph_flow_chain`: `email` has the data of its provider first, `big-orders` gets its first object, and `email` takes its place
- graph_flow, `graph_flow_remove_drain`: `big-orders` is removed and finishes its work, and `email` reads what it still sends
- graph_flow, `graph_flow_remove_drain`: the producer left the graph, and its subscriber finished its output and is Blocked
- graph_flow, `graph_flow_two_senders`: both leave, `left` has ceased, and `joined` takes what `right` sent after that
- graph_flow, `graph_flow_two_senders`: `left` leaves and has ceased, `right` stays, and `joined` takes what `right` sent after that
- graph_flow, `graph_flow_short_cut`: `orders` has ceased, and `joined` takes what `big-orders` sent after that
- graph_flow, `graph_flow_ways`: `orders` is removed with stop, and a change that `big-orders` had not processed is lost
- graph_flow, `graph_flow_ways`: `big-orders` is removed with stop, and does not process the change that waits for it
- graph_flow, `graph_flow_ways`: `big-orders` is restarted with stop, and runs again with the change that it had not processed still to come
- graph_flow, `graph_flow_ways`: with drain-then-stop `big-orders` finishes the output of `orders`
- graph_flow, `graph_flow_ways_switch`: `big-orders` is restarted with stop and switched off, and the change that waits for it waits for the user's start
- graph_flow, `graph_flow_ways_switch`: `orders` pushes `big-orders` off its place, and a person ends that error while the switch is off
- graph_flow, `graph_flow_ways_chain`: `big-orders` is removed with drain-then-stop, and `email` reads what it still sends
- graph_flow, `graph_flow_ways_chain`: the `stop` of `big-orders` fails for good while an order waits for it
- graph_flow, `graph_flow_ways_chain`: `big-orders` is removed with stop, and does not process the order that waits for it
- graph_flow, `graph_flow_ways_join`: `left` left the graph, `joined` is Blocked, and a record of `right` waits for it
- graph_flow, `graph_flow_ways_join`: a record of `left` that `joined` had not processed is lost
- graph_flow, `graph_flow_fan_in`: `left` is stopped by request, and `joined` is Running and waits
- graph_flow, `graph_flow_fan_in`: `left` is started again, and `joined` goes on by itself
- graph_flow, `graph_flow_empty_readers`: `audit` is Running before `orders` has an object, and takes its place when `orders` has one
- graph_flow, `graph_flow_empty_readers`: a later new object of `orders` still restarts its readers
- graph_flow, `graph_flow_empty_join`: `left` waits in Pending for the resource, `joined` is Running and waits, and the graph names `left`
- graph_flow, `graph_flow_empty_join`: `right` processes, `left` has no object, and `joined` reads nothing yet
- graph_flow, `graph_flow_empty_join`: `left` gets its first object, and `joined` takes its place on `left` and `right`
- graph_flow, `graph_flow_diamond`: `orders` is stopped, `big-orders` and `rush-orders` wait, and so does `all-orders`
- graph_flow, `graph_flow_diamond`: `big-orders` has a new object, `all-orders` begins again, and `rush-orders` goes on
- graph_flow, `graph_flow_diamond_remove_together`: `big-orders` has ceased because `orders` leaves, and `all-orders` takes what `rush-orders` sent after that
- graph_flow, `graph_flow_chain_stop`: `big-orders` drains while `email` reads it
- graph_flow, `graph_flow_chain_failure`: a component of the chain has failed, and its reader is Running and waits
- graph_flow, `graph_flow_chain_failure`: a component fails, its sender goes on, the graph starts it again and then fails it for its error
- graph_flow, `graph_flow_cycle`: with a cycle both are Running with their switches on for ever, and neither gets its starting data
- graph_flow, `graph_flow_cycle`: with a cycle both are Running and nothing needs fixing, and neither gets its starting data: each waits for the state of the other
