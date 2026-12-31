// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::sync::Arc;

use drasi_core::{
    interface::{FutureElementRef, FutureQueue, PushType, SessionControl},
    models::ElementReference,
};

pub async fn push_always(subject: &impl FutureQueue, session_control: &Arc<dyn SessionControl>) {
    let func1 = 1;
    let group1 = 1;
    let element1 = ElementReference::new("source1", "element1");

    // Push first item (due=20) and commit
    session_control.begin().await.expect("begin failed");
    let push1 = subject
        .push(PushType::Always, func1, group1, &element1, 10, 20)
        .await
        .expect("push failed");
    assert!(push1);
    session_control.commit().await.expect("commit failed");

    // Peek sees committed data
    let peek1 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek1, Some(20));

    // Push second item (due=30) and commit
    session_control.begin().await.expect("begin failed");
    let push2 = subject
        .push(PushType::Always, func1, group1, &element1, 10, 30)
        .await
        .expect("push failed");
    assert!(push2);
    session_control.commit().await.expect("commit failed");

    // Peek still returns earliest (20)
    let peek2 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek2, Some(20));

    // Push third item (due=15) and commit
    session_control.begin().await.expect("begin failed");
    let push3 = subject
        .push(PushType::Always, func1, group1, &element1, 10, 15)
        .await
        .expect("push failed");
    assert!(push3);
    session_control.commit().await.expect("commit failed");

    // Peek now returns new earliest (15)
    let peek3 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek3, Some(15));

    // Pop all items in a single session
    session_control.begin().await.expect("begin failed");

    let pop1 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop1,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 15,
            group_signature: group1,
        })
    );

    let pop2 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop2,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 20,
            group_signature: group1,
        })
    );

    let pop3 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop3,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 30,
            group_signature: group1,
        })
    );

    let pop4 = subject.pop().await.expect("pop failed");
    assert_eq!(pop4, None);

    session_control.commit().await.expect("commit failed");
}

pub async fn push_not_exists(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    let func1 = 1;
    let func2 = 2;
    let group1 = 1;
    let group2 = 2;

    let element1 = ElementReference::new("source1", "element1");

    // Push first item and commit
    session_control.begin().await.expect("begin failed");
    let push1 = subject
        .push(PushType::IfNotExists, func1, group1, &element1, 10, 20)
        .await
        .expect("push failed");
    assert!(push1);
    session_control.commit().await.expect("commit failed");

    // Peek sees committed data
    let peek1 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek1, Some(20));

    // Push remaining items in a second session
    session_control.begin().await.expect("begin failed");

    // Duplicate (same func+group) — should be rejected
    let push2 = subject
        .push(PushType::IfNotExists, func1, group1, &element1, 10, 30)
        .await
        .expect("push failed");
    assert!(!push2);

    // Different group — should succeed
    let push3 = subject
        .push(PushType::IfNotExists, func1, group2, &element1, 10, 15)
        .await
        .expect("push failed");
    assert!(push3);

    // Different func — should succeed
    let push4 = subject
        .push(PushType::IfNotExists, func2, group2, &element1, 10, 45)
        .await
        .expect("push failed");
    assert!(push4);

    session_control.commit().await.expect("commit failed");

    // Pop all items in a single session
    session_control.begin().await.expect("begin failed");

    let pop1 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop1,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 15,
            group_signature: group2,
        })
    );

    let pop2 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop2,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 20,
            group_signature: group1,
        })
    );

    let pop3 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop3,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 45,
            group_signature: group2,
        })
    );

    let pop4 = subject.pop().await.expect("pop failed");
    assert_eq!(pop4, None);

    session_control.commit().await.expect("commit failed");
}

pub async fn clear_removes_all(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    let element1 = ElementReference::new("source1", "element1");

    session_control.begin().await.expect("begin failed");

    // Push items to populate both the main sorted set and secondary index keys
    subject
        .push(PushType::Always, 1, 1, &element1, 10, 20)
        .await
        .expect("push failed");
    subject
        .push(PushType::Always, 2, 2, &element1, 10, 30)
        .await
        .expect("push failed");

    session_control.commit().await.expect("commit failed");

    // Verify items are present
    let peek = subject.peek_due_time().await.expect("peek failed");
    assert_eq!(peek, Some(20));

    // With no session open, clear acts at once.
    subject.clear().await.expect("clear failed");

    // Verify queue is empty
    let peek = subject.peek_due_time().await.expect("peek failed");
    assert_eq!(peek, None);

    session_control.begin().await.expect("begin failed");
    let pop = subject.pop().await.expect("pop failed");
    assert_eq!(pop, None);
    session_control.commit().await.expect("commit failed");
}

/// Entries of one function and group that share a due time but differ in
/// original time are separate entries: `remove` removes both, and popping one
/// leaves the other in the group.
pub async fn same_due_time_entries_are_tracked_separately(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    let func1 = 1;
    let group1 = 1;
    let element1 = ElementReference::new("source1", "element1");

    session_control.begin().await.expect("begin failed");
    for original_time in [10, 11] {
        let pushed = subject
            .push(
                PushType::Always,
                func1,
                group1,
                &element1,
                original_time,
                20,
            )
            .await
            .expect("push failed");
        assert!(pushed);
    }
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    subject.remove(func1, group1).await.expect("remove failed");
    session_control.commit().await.expect("commit failed");

    let peek = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek, None);
    session_control.begin().await.expect("begin failed");
    assert_eq!(subject.pop().await.expect("pop failed"), None);
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    for original_time in [10, 11] {
        let pushed = subject
            .push(
                PushType::Always,
                func1,
                group1,
                &element1,
                original_time,
                20,
            )
            .await
            .expect("push failed");
        assert!(pushed);
    }
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    let first = subject.pop().await.expect("pop failed");
    assert!(first.is_some());
    // The other entry is still scheduled for the group.
    let pushed = subject
        .push(PushType::IfNotExists, func1, group1, &element1, 12, 25)
        .await
        .expect("push failed");
    assert!(!pushed);
    let second = subject.pop().await.expect("pop failed");
    assert!(second.is_some());
    assert_ne!(first, second);
    assert_eq!(subject.pop().await.expect("pop failed"), None);
    session_control.commit().await.expect("commit failed");
}

pub async fn push_overwrite(subject: &impl FutureQueue, session_control: &Arc<dyn SessionControl>) {
    let func1 = 1;
    let func2 = 2;
    let group1 = 1;
    let group2 = 2;

    let element1 = ElementReference::new("source1", "element1");

    // Push first item (func1, group1, due=20) and commit
    session_control.begin().await.expect("begin failed");
    let push1 = subject
        .push(PushType::Overwrite, func1, group1, &element1, 10, 20)
        .await
        .expect("push failed");
    assert!(push1);
    session_control.commit().await.expect("commit failed");

    // Peek sees committed data
    let peek1 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek1, Some(20));

    // Overwrite (func1, group1) with due=30 — replaces the due=20 entry
    session_control.begin().await.expect("begin failed");
    let push2 = subject
        .push(PushType::Overwrite, func1, group1, &element1, 10, 30)
        .await
        .expect("push failed");
    assert!(push2);
    session_control.commit().await.expect("commit failed");

    // Peek now returns 30 (20 was overwritten)
    let peek2 = subject.peek_due_time().await.expect("peek_due_time failed");
    assert_eq!(peek2, Some(30));

    // Push remaining items and commit
    session_control.begin().await.expect("begin failed");

    let push3 = subject
        .push(PushType::Overwrite, func1, group2, &element1, 10, 15)
        .await
        .expect("push failed");
    assert!(push3);

    let push4 = subject
        .push(PushType::Overwrite, func2, group2, &element1, 10, 45)
        .await
        .expect("push failed");
    assert!(push4);

    let push5 = subject
        .push(PushType::Overwrite, func2, group2, &element1, 10, 50)
        .await
        .expect("push failed");
    assert!(push5);

    session_control.commit().await.expect("commit failed");

    // Pop all items in a single session
    session_control.begin().await.expect("begin failed");

    let pop1 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop1,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 15,
            group_signature: group2,
        })
    );

    let pop2 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop2,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 30,
            group_signature: group1,
        })
    );

    let pop3 = subject.pop().await.expect("pop failed");
    assert_eq!(
        pop3,
        Some(FutureElementRef {
            element_ref: element1.clone(),
            original_time: 10,
            due_time: 50,
            group_signature: group2,
        })
    );

    let pop4 = subject.pop().await.expect("pop failed");
    assert_eq!(pop4, None);

    session_control.commit().await.expect("commit failed");
}

/// Adds an entry of the function 1 for this group, with the original time 10.
async fn push(
    subject: &(impl FutureQueue + ?Sized),
    how: PushType,
    group: u64,
    due_time: u64,
) -> bool {
    let element = ElementReference::new("source1", "element1");
    let pushed = subject.push(how, 1, group, &element, 10, due_time).await;
    pushed.expect("push failed")
}

async fn first_due(subject: &(impl FutureQueue + ?Sized)) -> Option<u64> {
    subject.peek_due_time().await.expect("peek_due_time failed")
}

async fn popped_due(subject: &impl FutureQueue) -> Option<u64> {
    let popped = subject.pop().await.expect("pop failed");
    popped.map(|entry| entry.due_time)
}

/// The first due time that a step reads counts what the same step has pushed, replaced
/// and removed. A step asks for the time of its next notice by it.
pub async fn a_step_sees_what_it_pushed(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    session_control.begin().await.expect("begin failed");
    assert_eq!(first_due(subject).await, None);
    assert!(push(subject, PushType::Always, 1, 30).await);
    assert_eq!(first_due(subject).await, Some(30));
    assert!(push(subject, PushType::Always, 2, 20).await);
    assert_eq!(first_due(subject).await, Some(20));
    session_control.commit().await.expect("commit failed");
    assert_eq!(first_due(subject).await, Some(20));

    // The same over entries that an earlier step left.
    session_control.begin().await.expect("begin failed");
    assert_eq!(first_due(subject).await, Some(20));
    assert!(push(subject, PushType::Overwrite, 2, 40).await);
    assert_eq!(first_due(subject).await, Some(30));
    assert!(push(subject, PushType::Always, 3, 10).await);
    assert_eq!(first_due(subject).await, Some(10));
    subject.remove(1, 3).await.expect("remove failed");
    subject.remove(1, 1).await.expect("remove failed");
    assert_eq!(first_due(subject).await, Some(40));
    session_control.commit().await.expect("commit failed");
    assert_eq!(first_due(subject).await, Some(40));
}

/// A step that pops while the first due time has passed takes what is due and nothing
/// more: an entry that it popped does not count any longer.
pub async fn a_step_pops_only_what_is_due(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    session_control.begin().await.expect("begin failed");
    for (group, due_time) in [(1, 10), (2, 20), (3, 1000)] {
        assert!(push(subject, PushType::Always, group, due_time).await);
    }
    session_control.commit().await.expect("commit failed");

    let now = 100;
    let mut taken = Vec::new();
    session_control.begin().await.expect("begin failed");
    while taken.len() < 3 && first_due(subject).await.is_some_and(|due| due <= now) {
        taken.push(popped_due(subject).await);
    }
    assert_eq!(taken, [Some(10), Some(20)]);
    assert_eq!(first_due(subject).await, Some(1000));
    session_control.commit().await.expect("commit failed");
    assert_eq!(first_due(subject).await, Some(1000));
}

/// An entry that a step popped can be pushed again in the same step, and is one entry
/// then. Its group counts as empty in between.
pub async fn a_step_pushes_again_what_it_popped(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    session_control.begin().await.expect("begin failed");
    assert!(push(subject, PushType::Always, 1, 20).await);
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    assert_eq!(popped_due(subject).await, Some(20));
    assert_eq!(first_due(subject).await, None);
    assert!(push(subject, PushType::IfNotExists, 1, 20).await);
    assert_eq!(first_due(subject).await, Some(20));
    assert!(!push(subject, PushType::IfNotExists, 1, 30).await);
    assert_eq!(popped_due(subject).await, Some(20));
    assert_eq!(first_due(subject).await, None);
    assert_eq!(popped_due(subject).await, None);
    session_control.commit().await.expect("commit failed");
    assert_eq!(first_due(subject).await, None);

    session_control.begin().await.expect("begin failed");
    assert!(push(subject, PushType::IfNotExists, 1, 30).await);
    session_control.commit().await.expect("commit failed");
    assert_eq!(first_due(subject).await, Some(30));
}

/// Nothing is left of a step that was undone, in either direction.
pub async fn an_undone_step_leaves_the_queue_as_it_was(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    session_control.begin().await.expect("begin failed");
    assert!(push(subject, PushType::Always, 1, 20).await);
    assert!(push(subject, PushType::Always, 2, 30).await);
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    assert_eq!(popped_due(subject).await, Some(20));
    subject.remove(1, 2).await.expect("remove failed");
    assert!(push(subject, PushType::Always, 3, 5).await);
    assert_eq!(first_due(subject).await, Some(5));
    session_control.rollback().expect("rollback failed");
    assert_eq!(first_due(subject).await, Some(20));

    session_control.begin().await.expect("begin failed");
    assert_eq!(popped_due(subject).await, Some(20));
    assert_eq!(popped_due(subject).await, Some(30));
    assert_eq!(popped_due(subject).await, None);
    session_control.commit().await.expect("commit failed");
}

/// A `clear` during a step is a part of the step: the step sees no entry any longer,
/// neither a committed one nor one of its own, can push new ones, and an undone step
/// leaves the queue as it was.
pub async fn a_step_clears_the_queue(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    session_control.begin().await.expect("begin failed");
    assert!(push(subject, PushType::Always, 1, 20).await);
    assert!(push(subject, PushType::Always, 2, 30).await);
    session_control.commit().await.expect("commit failed");

    for is_undone in [true, false] {
        session_control.begin().await.expect("begin failed");
        assert!(push(subject, PushType::Always, 3, 10).await);
        subject.clear().await.expect("clear failed");
        assert_eq!(first_due(subject).await, None);
        assert_eq!(popped_due(subject).await, None);
        // The groups are empty too.
        for (group, due_time) in [(1, 50), (3, 60)] {
            assert!(push(subject, PushType::IfNotExists, group, due_time).await);
        }
        subject.remove(1, 1).await.expect("remove failed");
        assert_eq!(first_due(subject).await, Some(60));
        if is_undone {
            session_control.rollback().expect("rollback failed");
            assert_eq!(first_due(subject).await, Some(20));
        } else {
            session_control.commit().await.expect("commit failed");
            assert_eq!(first_due(subject).await, Some(60));
        }
    }

    session_control.begin().await.expect("begin failed");
    assert!(!push(subject, PushType::IfNotExists, 3, 70).await);
    for due_time in [Some(60), None] {
        assert_eq!(popped_due(subject).await, due_time);
    }
    session_control.commit().await.expect("commit failed");
}

/// Nothing remembers the entry of a step that was undone, whether the step asked for its
/// first due time or not.
pub async fn an_undone_push_is_forgotten(
    subject: &(impl FutureQueue + ?Sized),
    session_control: &Arc<dyn SessionControl>,
) {
    assert_eq!(first_due(subject).await, None);
    for asks in [false, true] {
        session_control.begin().await.expect("begin failed");
        assert!(push(subject, PushType::Always, 1, 20).await);
        if asks {
            assert_eq!(first_due(subject).await, Some(20));
        }
        session_control.rollback().expect("rollback failed");
        assert_eq!(first_due(subject).await, None);
    }
}

/// The parts of an entry stay apart, also when they join to one text: the two numbers of
/// its group, and the namespace and the id of its element.
pub async fn parts_that_join_to_one_text_make_two_entries(
    subject: &impl FutureQueue,
    session_control: &Arc<dyn SessionControl>,
) {
    let ids = super::JOINED_IDS.into_iter().flatten();
    let elements: Vec<_> = ids
        .map(|(namespace, id)| ElementReference::new(namespace, id))
        .collect();
    session_control.begin().await.expect("begin failed");
    for (function, group) in [(1, 11), (11, 1)] {
        for (index, element) in elements.iter().enumerate() {
            let how = match index {
                0 => PushType::IfNotExists,
                _ => PushType::Always,
            };
            let pushed = subject.push(how, function, group, element, 10, 20).await;
            assert!(pushed.expect("push failed"));
        }
    }
    session_control.commit().await.expect("commit failed");

    session_control.begin().await.expect("begin failed");
    subject.remove(11, 1).await.expect("remove failed");
    let mut left = elements;
    while let Some(entry) = subject.pop().await.expect("pop failed") {
        assert_eq!(entry.group_signature, 11);
        let index = left.iter().position(|it| *it == entry.element_ref);
        left.remove(index.expect("an entry that was pushed"));
    }
    assert_eq!(left, []);
    session_control.commit().await.expect("commit failed");
}
