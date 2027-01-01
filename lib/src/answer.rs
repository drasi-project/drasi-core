// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The answer to a request in a channel.

use tokio::sync::{mpsc, oneshot};

/// Waits for the answer to a request that was sent through `requests`, with the other half of
/// `answer` in it. None when nobody answers it, because the receiver of the requests is gone.
///
/// It is not enough to wait for `answer`. A request that is sent while the receiver is dropped
/// can stay in the channel for as long as a sender lives: it gets its place first and is put
/// there after that, and the receiver looks only once at what is there. Then nobody answers it,
/// and nobody drops it. So whoever sends a request with an answer in it waits here.
///
/// Dropping the future is safe: an answer that came stays in `answer`.
pub(crate) async fn of<M, T>(
    requests: &mpsc::Sender<M>,
    answer: &mut oneshot::Receiver<T>,
) -> Option<T> {
    tokio::select! {
        biased;
        answer = &mut *answer => return answer.ok(),
        () = requests.closed() => {}
    }
    // The answer can have come before the end, between the two looks.
    answer.try_recv().ok()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The controller of a graph ends while the driver asks it something: the request has its
    /// place in the channel, and is put there when the receiver is gone.
    #[tokio::test(start_paused = true)]
    async fn nobody_answers_a_request_that_comes_as_its_receiver_goes() {
        let (requests, receiver) = mpsc::channel(1);
        let place = requests.reserve().await.unwrap();
        drop(receiver);
        let (reply, mut answer) = oneshot::channel::<()>();
        place.send(reply);
        // The channel has not dropped it, so the answer alone would never come.
        let waits = Err(oneshot::error::TryRecvError::Empty);
        assert_eq!(answer.try_recv(), waits);
        let limit = Duration::from_secs(60);
        let waited = tokio::time::timeout(limit, of(&requests, &mut answer)).await;
        assert_eq!(waited.expect("the wait ends"), None);
    }

    #[tokio::test]
    async fn an_answer_from_before_the_end_counts() {
        let (requests, mut receiver) = mpsc::channel(1);
        let (reply, mut answer) = oneshot::channel();
        requests.send(reply).await.unwrap();
        receiver.recv().await.unwrap().send("yes").unwrap();
        drop(receiver);
        assert_eq!(of(&requests, &mut answer).await, Some("yes"));
    }
}
