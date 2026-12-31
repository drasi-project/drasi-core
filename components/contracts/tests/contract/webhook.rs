// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.3 A reaction that calls an outside system.

use drasi_plugin_sdk::prelude::*;

use drasi_contracts::contract::testing::LoneComponent;

/// Posts each record to a web address.
#[derive(Settings)]
pub struct Webhook {
    #[setting(keeps_data)]
    url: String,
    #[setting(secret, keeps_data)]
    token: Secret,
    #[setting(skip)]
    http: Option<reqwest::Client>,
}

#[component("example/webhook")]
impl Reaction for Webhook {
    fn ports(_: &Self, ports: &mut Ports) -> Result<()> {
        ports.input("in");
        Ok(())
    }

    async fn start(&mut self) -> Result<()> {
        self.http = Some(reqwest::Client::builder().build()?);
        Ok(())
    }

    async fn step(&self, record: Record, _: &mut Step<'_>) -> Result<()> {
        retry(Duration::from_secs(60), || self.post(&record)).await
    }
}

impl Webhook {
    async fn post(&self, record: &Record) -> Result<()> {
        let http = self
            .http
            .as_ref()
            .ok_or_else(|| Error::permanent("not started"))?;
        let post = http.post(&self.url).bearer_auth(self.token.reveal());
        let post = post.header("Idempotency-Key", record.id().to_string());
        let status = post.json(record.changes()).send().await?.status();
        match status.as_u16() {
            200..=299 => Ok(()),
            429 => Err(Error::retryable(status).after(Duration::from_secs(5))),
            500.. => Err(Error::retryable(status)),
            _ => Err(Error::permanent(status)),
        }
    }
}

/// A web server that answers each request with the next status, and gives the
/// requests that it got.
async fn server(
    answers: &'static [u16],
) -> Result<(String, tokio::task::JoinHandle<Result<Vec<String>>>)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    let serve = async move {
        let mut requests = Vec::new();
        for status in answers {
            let (mut socket, _) = listener.accept().await?;
            let mut request = String::new();
            while !request.ends_with("}]") {
                let mut bytes = [0; 4096];
                let read = socket.read(&mut bytes).await?;
                assert!(read > 0, "the request ended early: {request}");
                request.push_str(std::str::from_utf8(&bytes[..read])?);
            }
            requests.push(request);
            let answer =
                format!("HTTP/1.1 {status} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            socket.write_all(answer.as_bytes()).await?;
        }
        Ok(requests)
    };
    Ok((url, tokio::spawn(serve)))
}

#[tokio::test]
async fn tries_again_with_the_same_key() -> Result<()> {
    let (url, requests) = server(&[500, 204]).await?;
    let settings = serde_json::json!({ "url": url, "token": "t0ken" });
    let mut graph = LoneComponent::of::<Webhook>(settings)?;
    let order = Change::insert(Node::new("Order", "1").set("total", 250));
    let error = graph.step("in", order.clone()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "the component is not started: call `LoneComponent::start` first"
    );

    graph.start().await?;
    graph.step("in", order).await?;
    let requests = requests.await??;
    let key = |request: &String| {
        let request = request.to_lowercase();
        assert!(request.contains("authorization: bearer t0ken"));
        let key = request
            .lines()
            .find_map(|line| line.strip_prefix("idempotency-key: "));
        key.map(str::to_owned)
    };
    assert_eq!(requests.len(), 2);
    assert!(key(&requests[0]).is_some_and(|key| key.ends_with("/out/1/2")));
    assert_eq!(key(&requests[0]), key(&requests[1]));
    Ok(())
}

#[tokio::test]
async fn a_permanent_error_ends_the_tries() -> Result<()> {
    let (url, requests) = server(&[404]).await?;
    let settings = serde_json::json!({ "url": url, "token": "t" });
    let graph = LoneComponent::started::<Webhook>(settings).await?;
    let error = graph
        .step("in", Change::insert(Row::new("1")))
        .await
        .unwrap_err();
    assert!(!error.is_retryable());
    assert_eq!(requests.await??.len(), 1);
    Ok(())
}
