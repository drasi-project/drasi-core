// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! 1.4 A bootstrap provider.

use drasi_contracts::contract::testing::LoneComponent;

use drasi_plugin_sdk::prelude::*;
use tokio::{
    fs::File,
    io::{AsyncBufReadExt, BufReader},
};
use tokio_stream::wrappers::LinesStream;

/// Gives the orders of a text file, one `id,total` on each line.
#[derive(Settings)]
pub struct OrderFile {
    /// The file to read.
    path: String,
}

#[component("example/order-file")]
impl BootstrapProvider for OrderFile {
    async fn provide(&self, request: &StartRequest) -> Result<ChangeStream> {
        if !request.wants("Order") {
            return Ok(ChangeStream::empty());
        }
        let lines = BufReader::new(File::open(&self.path).await?).lines();
        Ok(ChangeStream::from(
            LinesStream::new(lines).map(|line| order(&line?)),
        ))
    }
}

fn order(line: &str) -> Result<Change> {
    let (id, total) = line
        .split_once(',')
        .ok_or_else(|| Error::permanent("a line is `id,total`"))?;
    let total: f64 = total.parse().map_err(Error::permanent)?;
    Ok(Change::insert(Node::new("Order", id).set("total", total)))
}

fn request(labels: &[&str]) -> StartRequest {
    StartRequest {
        port: "in".to_owned(),
        labels: labels.iter().map(ToString::to_string).collect(),
    }
}

#[tokio::test]
async fn gives_the_orders_that_a_port_wants() -> Result<()> {
    let path = std::env::temp_dir().join(format!("order-file-{}", std::process::id()));
    std::fs::write(&path, "1,250\n2,20.5\n")?;
    let graph = LoneComponent::started::<OrderFile>(serde_json::json!({ "path": path })).await?;
    let every = graph.provide(&request(&[])).await?;
    let orders = graph.provide(&request(&["Order"])).await?;
    let payments = graph.provide(&request(&["Payment"])).await?;
    std::fs::write(&path, "1;250\n")?;
    let wrong = graph.provide(&request(&[])).await.unwrap_err();
    std::fs::remove_file(&path)?;

    assert_eq!(every, orders);
    assert_eq!(orders[1], order("2,20.5")?);
    assert_eq!(orders.len(), 2);
    assert!(payments.is_empty());
    assert!(!wrong.is_retryable());
    Ok(())
}
