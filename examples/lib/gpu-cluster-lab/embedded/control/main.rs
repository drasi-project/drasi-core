// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! The `gpu-control` service: the lab's commands, the evaluation of the
//! graph's placement proposals, scenario loads, readiness, and the read
//! proxies the browser uses.

use anyhow::{Context, Result};
use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use futures_util::{future::try_join_all, StreamExt};
use gpu_contracts::*;
use gpu_control::{
    db::{self, Table},
    proposal::Proposal,
    readiness::{self, Views},
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::watch;
use tower_http::services::ServeDir;
use uuid::Uuid;

/// How long a scenario load waits for the graph to show the loaded fleet.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// A proposal carries one policy decision per workload and cluster.
const PROPOSAL_LIMIT: usize = 1024 * 1024;

#[derive(Clone)]
struct App {
    config: PgPool,
    placements: PgPool,
    reset: PgPool,
    shutdown: watch::Receiver<bool>,
    client: reqwest::Client,
    drasi: String,
    sse: String,
    origin: String,
    token: String,
    csrf: String,
    ready_timeout: Duration,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ApiError {}
type ApiResult<T> = std::result::Result<T, ApiError>;
impl ApiError {
    fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            code: "INVALID_REQUEST",
            message: message.into(),
        }
    }
    fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "REVISION_CONFLICT",
            message: message.into(),
        }
    }
    /// A request body that cannot be read at all.
    fn malformed(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "INVALID_REQUEST",
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "NOT_FOUND",
            message: message.into(),
        }
    }
    /// A failure of the service itself, whatever caused it.
    fn failed(error: anyhow::Error) -> Self {
        tracing::error!(error=%error,"demo operation failed");
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "OPERATION_FAILED",
            message: "Operation failed; inspect the control service logs".into(),
        }
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        let constraint = error
            .downcast_ref::<sqlx::Error>()
            .and_then(|e| e.as_database_error())
            .and_then(|e| e.code())
            .is_some_and(|code| code.starts_with("23") || code.starts_with("22"));
        if constraint {
            tracing::error!(error=%error,"demo operation failed");
            Self::invalid("Database constraint rejected the command")
        } else {
            Self::failed(error)
        }
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"code":self.code,"message":self.message})),
        )
            .into_response()
    }
}

fn header<'a>(h: &'a HeaderMap, key: &str) -> ApiResult<&'a str> {
    h.get(key)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::invalid(format!("Missing {key}")))
}
fn authorize(app: &App, h: &HeaderMap, internal: bool) -> ApiResult<()> {
    // Reject browser origins even with an internal token: internal credentials never belong in a browser.
    if h.get("origin").is_none()
        && h.get("authorization").and_then(|h| h.to_str().ok())
            == Some(format!("Bearer {}", app.token).as_str())
    {
        return Ok(());
    }
    if !internal
        && h.get("origin").and_then(|h| h.to_str().ok()) == Some(app.origin.as_str())
        && h.get("x-csrf-token").and_then(|h| h.to_str().ok()) == Some(app.csrf.as_str())
    {
        return Ok(());
    }
    Err(ApiError {
        status: StatusCode::FORBIDDEN,
        code: "FORBIDDEN",
        message: "Command authorization failed".into(),
    })
}
async fn receipt(
    conn: &mut sqlx::PgConnection,
    kind: &str,
    key: &str,
    hash: &str,
) -> ApiResult<Option<Value>> {
    nonempty(key).map_err(|e| ApiError::invalid(e.to_string()))?;
    let row:Option<(String,Value)> = sqlx::query_as("SELECT payload_hash,response FROM command_receipts WHERE operation_kind=$1 AND request_key=$2")
        .bind(kind).bind(key).fetch_optional(conn).await?;
    match row {
        Some((old, value)) if old == hash => Ok(Some(value)),
        Some(_) => Err(ApiError::conflict(
            "Idempotency key was used for different content",
        )),
        None => Ok(None),
    }
}
async fn save_receipt(
    conn: &mut sqlx::PgConnection,
    kind: &str,
    key: &str,
    hash: &str,
    response: &Value,
) -> ApiResult<()> {
    sqlx::query("INSERT INTO command_receipts(operation_kind,request_key,payload_hash,response) VALUES ($1,$2,$3,$4)")
        .bind(kind).bind(key).bind(hash).bind(response).execute(conn).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClusterRequest {
    cluster_id: String,
    name: String,
    region: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRequest {
    host_id: String,
    cluster_id: String,
    hardware_profile_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GpuRequest {
    host_id: String,
    gpu_index: u8,
    hardware_profile_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkloadRequest {
    name: String,
    profile_id: String,
    data_profile_id: String,
    purpose: String,
    replicas: u32,
    spread_across_domains: bool,
}

async fn create(
    State(app): State<App>,
    Path(kind): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    authorize(&app, &headers, false)?;
    let key = header(&headers, "idempotency-key")?;
    let fingerprint = hash("command-v1", &(&kind, &body))?;
    let mut tx = app.config.begin().await?;
    db::lock(&mut tx).await?;
    if let Some(value) = receipt(&mut tx, &kind, key, &fingerprint).await? {
        return Ok((StatusCode::OK, Json(value)).into_response());
    }
    let parse = |error: serde_json::Error| ApiError::invalid(error.to_string());
    let (identity, gpu_ids) = match kind.as_str() {
        "clusters" => {
            let c: ClusterRequest = serde_json::from_value(body).map_err(parse)?;
            let row = db::insert(
                &mut tx,
                Table::Clusters,
                &Cluster {
                    cluster_id: c.cluster_id,
                    name: c.name,
                    region: c.region,
                    revision: 1,
                },
            )
            .await?;
            (row["cluster_id"].clone(), None)
        }
        "hosts" => {
            let h: HostRequest = serde_json::from_value(body).map_err(parse)?;
            if h.hardware_profile_id != "h100-nvl-pair-v1" {
                return Err(ApiError::invalid("Unknown hardware profile"));
            }
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT FROM gpu_inventory WHERE host_id=$1)")
                    .bind(&h.host_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if exists {
                return Err(ApiError::conflict("Worker already exists"));
            }
            let mut ids = Vec::new();
            for slot in 0..2 {
                let g = Gpu::new(&h.host_id, &h.cluster_id, slot);
                db::insert(&mut tx, Table::Gpus, &g).await?;
                db::insert(&mut tx, Table::Settings, &Settings::baseline(g.gpu_id)).await?;
                ids.push(g.gpu_id);
            }
            (json!(h.host_id), Some(ids))
        }
        "gpus" => {
            let h: GpuRequest = serde_json::from_value(body).map_err(parse)?;
            if h.hardware_profile_id != "h100-nvl-pair-v1" {
                return Err(ApiError::invalid("Unknown hardware profile"));
            }
            let cluster: Option<String> =
                sqlx::query_scalar("SELECT cluster_id FROM gpu_inventory WHERE host_id=$1 LIMIT 1")
                    .bind(&h.host_id)
                    .fetch_optional(&mut *tx)
                    .await?;
            let cluster =
                cluster.ok_or_else(|| ApiError::invalid("Worker must have a registered slot"))?;
            let g = Gpu::new(&h.host_id, &cluster, h.gpu_index);
            let row = db::insert(&mut tx, Table::Gpus, &g).await?;
            db::insert(&mut tx, Table::Settings, &Settings::baseline(g.gpu_id)).await?;
            (row["gpu_id"].clone(), None)
        }
        "workloads" => {
            let w: WorkloadRequest = serde_json::from_value(body).map_err(parse)?;
            let mut w = Workload::from_profile(
                &w.name,
                &w.profile_id,
                w.replicas,
                &w.data_profile_id,
                &w.purpose,
            )
            .map(|mut row| {
                row.spread_across_domains = w.spread_across_domains;
                row
            })
            .map_err(|e| ApiError::invalid(e.to_string()))?;
            w.revision = 1;
            let row = db::insert(&mut tx, Table::Workloads, &w).await?;
            (row["workload_id"].clone(), None)
        }
        _ => return Err(ApiError::invalid("Unknown command collection")),
    };
    db::configuration(&mut tx)
        .await?
        .validate()
        .map_err(|e| ApiError::invalid(e.to_string()))?;
    let response = json!({"status":"committed","id":identity,"revision":"1","gpu_ids":gpu_ids});
    save_receipt(&mut tx, &kind, key, &fingerprint, &response).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(response)).into_response())
}

fn table(kind: &str) -> ApiResult<Table> {
    match kind {
        "gpus" => Ok(Table::Gpus),
        "workloads" => Ok(Table::Workloads),
        "policies" => Ok(Table::Policies),
        "telemetry" => Ok(Table::Settings),
        _ => Err(ApiError::invalid("Unknown command collection")),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    #[serde(with = "decimal")]
    expected_revision: u64,
    changes: Value,
}

async fn update_row(
    conn: &mut sqlx::PgConnection,
    t: Table,
    id: &str,
    patch: Patch,
) -> ApiResult<Value> {
    let changes = patch
        .changes
        .as_object()
        .ok_or_else(|| ApiError::invalid("changes must be an object"))?;
    if changes.is_empty() || changes.keys().any(|k| !t.editable().contains(&k.as_str())) {
        return Err(ApiError::invalid("Unknown or immutable field"));
    }
    let sql = format!(
        "SELECT to_jsonb(t)-'updated_at' FROM {} t WHERE {}::text=$1",
        t.name(),
        t.key()
    );
    let mut value: Value = sqlx::query_scalar(&sql)
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| ApiError::not_found("Record not found"))?;
    if value["revision"].as_u64() != Some(patch.expected_revision) {
        return Err(ApiError::conflict(
            "Revision changed; refresh the query view",
        ));
    }
    let object = value
        .as_object_mut()
        .ok_or_else(|| ApiError::invalid("Invalid stored row"))?;
    for (k, v) in changes {
        let v = if t.sets().contains(&k.as_str()) {
            db::sorted_set(v).map_err(|e| ApiError::invalid(format!("{k}: {e}")))?
        } else {
            v.clone()
        };
        object.insert(k.clone(), v);
    }
    if matches!(t, Table::Workloads) && changes.contains_key("profile_id") {
        let profile = object["profile_id"]
            .as_str()
            .ok_or_else(|| ApiError::invalid("Invalid profile"))?;
        let p = serving_profiles()
            .into_iter()
            .find(|p| p.profile_id == profile)
            .ok_or_else(|| ApiError::invalid("Unknown serving profile"))?;
        object.insert("model_ref".into(), json!(p.model_ref));
        object.insert("memory_mib_per_replica".into(), json!(p.memory_mib));
        object.insert("compute_units_per_replica".into(), json!(p.compute_units));
    }
    let columns = t
        .columns()
        .iter()
        .filter(|c| **c != t.key())
        .copied()
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "UPDATE {t} SET ({columns})=(SELECT {columns} FROM jsonb_populate_record(NULL::{t},$1))
        WHERE {key}::text=$2 RETURNING to_jsonb({t})-'updated_at'",
        t = t.name(),
        key = t.key()
    );
    Ok(sqlx::query_scalar(&sql)
        .bind(value)
        .bind(id)
        .fetch_one(conn)
        .await?)
}
async fn update(
    State(app): State<App>,
    Path((kind, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(p): Json<Patch>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false)?;
    let mut tx = app.config.begin().await?;
    db::lock(&mut tx).await?;
    let value = update_row(&mut tx, table(&kind)?, &id, p).await?;
    db::configuration(&mut tx)
        .await?
        .validate()
        .map_err(|e| ApiError::invalid(e.to_string()))?;
    tx.commit().await?;
    Ok(Json(
        json!({"status":"committed","id":id,"revision":value["revision"].to_string()}),
    ))
}
async fn telemetry(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    p: Json<Patch>,
) -> ApiResult<Json<Value>> {
    update(State(app), Path(("telemetry".into(), id)), headers, p).await
}
async fn remove(
    State(app): State<App>,
    Path((kind, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    authorize(&app, &headers, false)?;
    if !["gpus", "workloads"].contains(&kind.as_str()) {
        return Err(ApiError::invalid("Deletion not supported"));
    }
    let revision: u64 = header(&headers, "if-match")?
        .trim_matches('"')
        .parse()
        .map_err(|_| ApiError::invalid("Invalid If-Match revision"))?;
    let t = table(&kind)?;
    let mut tx = app.config.begin().await?;
    db::lock(&mut tx).await?;
    let sql = format!(
        "DELETE FROM {} WHERE {}::text=$1 AND revision=$2",
        t.name(),
        t.key()
    );
    let changed = sqlx::query(&sql)
        .bind(id)
        .bind(i64::try_from(revision).map_err(|_| ApiError::invalid("Revision out of range"))?)
        .execute(&mut *tx)
        .await?;
    if changed.rows_affected() != 1 {
        return Err(ApiError::conflict("Record absent or revision changed"));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupPatch {
    gpu_revisions: BTreeMap<Uuid, String>,
    changes: Value,
}
async fn group_telemetry(
    State(app): State<App>,
    Path((kind, id)): Path<(String, String)>,
    h: HeaderMap,
    Json(p): Json<GroupPatch>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &h, false)?;
    let mut tx = app.config.begin().await?;
    db::lock(&mut tx).await?;
    let filter = match kind.as_str() {
        "hosts" => "g.host_id",
        "regions" => "c.region",
        _ => return Err(ApiError::invalid("Unknown telemetry group")),
    };
    let sql=format!("SELECT g.gpu_id FROM gpu_inventory g JOIN regional_clusters c USING(cluster_id) WHERE {filter}=$1 ORDER BY g.gpu_id");
    let ids: Vec<Uuid> = sqlx::query_scalar(&sql)
        .bind(&id)
        .fetch_all(&mut *tx)
        .await?;
    if ids.is_empty() || ids != p.gpu_revisions.keys().copied().collect::<Vec<_>>() {
        return Err(ApiError::conflict("GPU membership changed"));
    }
    for gpu in ids {
        let revision = p.gpu_revisions[&gpu]
            .parse()
            .map_err(|_| ApiError::invalid("Invalid GPU revision"))?;
        update_row(
            &mut tx,
            Table::Settings,
            &gpu.to_string(),
            Patch {
                expected_revision: revision,
                changes: p.changes.clone(),
            },
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(json!({"id":id,"status":"committed"})))
}

/// The graph's placement proposal: the optimizer's answer with the
/// capacities and policy decisions it was computed from. Every proposal that
/// can be read is answered with 200 and an outcome, also when nothing is
/// recorded; the reaction that posts it retries only a failure of the service.
async fn propose(State(app): State<App>, h: HeaderMap, body: Bytes) -> ApiResult<Json<Value>> {
    authorize(&app, &h, true)?;
    let proposal = Proposal::parse(&body)
        .map_err(|e| ApiError::malformed(format!("Placement proposal cannot be read: {e}")))?;
    let answer = db::submit(&app.placements, &proposal)
        .await
        .map_err(ApiError::failed)?;
    Ok(Json(json!({
        "outcome": answer.outcome,
        "decision_id": answer.decision_id,
        "plan_version": answer.plan_version.to_string(),
    })))
}

fn snapshot_url(sse: &str, alias: &str) -> Result<reqwest::Url> {
    Ok(reqwest::Url::parse(sse)?.join(&format!("/snapshot/{alias}"))?)
}

/// The current rows of one UI query, from the SSE reaction's snapshot.
async fn snapshot_rows(app: &App, query: &str) -> std::result::Result<Vec<Value>, String> {
    let unavailable = |error: &dyn std::fmt::Display| {
        tracing::debug!(query, %error, "readiness snapshot unavailable");
        format!("the {query} snapshot is unavailable")
    };
    let url = snapshot_url(&app.sse, query).map_err(|e| unavailable(&e))?;
    let response = app
        .client
        .get(url)
        .send()
        .await
        .map_err(|e| unavailable(&e))?;
    if !response.status().is_success() {
        return Err(unavailable(&response.status()));
    }
    let body: Value = response.json().await.map_err(|e| unavailable(&e))?;
    readiness::rows(&body).map_err(|e| unavailable(&e))
}

/// The management API's listing of the running graph.
async fn component_listing(app: &App) -> std::result::Result<Value, String> {
    let unavailable = |error: &dyn std::fmt::Display| {
        tracing::debug!(%error, "readiness listing unavailable");
        "the listing of the running graph is unavailable".to_owned()
    };
    let response = app
        .client
        .get(format!("{}/api/v1/instances/gpu-demo/runtime", app.drasi))
        .send()
        .await
        .map_err(|e| unavailable(&e))?;
    if !response.status().is_success() {
        return Err(unavailable(&response.status()));
    }
    response.json().await.map_err(|e| unavailable(&e))
}

/// The fleet state, once the graph runs and its UI queries show it settled;
/// otherwise what is not there yet.
async fn readiness(app: &App) -> Result<std::result::Result<FleetState, String>> {
    let running = component_listing(app)
        .await
        .and_then(|listing| readiness::components(&listing));
    if let Err(reason) = running {
        return Ok(Err(reason));
    }
    let rows = match try_join_all(readiness::QUERIES.map(|query| snapshot_rows(app, query))).await {
        Ok(rows) => rows,
        Err(reason) => return Ok(Err(reason)),
    };
    let rows = <[Vec<Value>; 6]>::try_from(rows)
        .map_err(|_| anyhow::anyhow!("readiness snapshots are incomplete"))?;
    // The database is read after the snapshots: rows that match it were not
    // overtaken by a change in between.
    let fleet = db::fleet_state(&mut *app.placements.acquire().await?)
        .await?
        .context("fleet state is not initialized")?;
    Ok(readiness::assess(&fleet, &Views::new(rows)).map(|_| fleet))
}

async fn reset(
    State(app): State<App>,
    Path(name): Path<String>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    authorize(&app, &h, false)?;
    let name = if name == "regional" {
        "regional-boundary".to_owned()
    } else {
        name
    };
    fixtures::load(&name).map_err(|e| ApiError::invalid(e.to_string()))?;
    let outcome = async {
        let mut transaction = app.reset.begin().await?;
        db::load_scenario(&mut transaction, &name).await?;
        transaction.commit().await?;
        let deadline = tokio::time::Instant::now() + app.ready_timeout;
        loop {
            match readiness(&app).await? {
                Ok(fleet) => {
                    anyhow::ensure!(
                        fleet.scenario == name,
                        "another scenario was loaded during the reset"
                    );
                    return Ok::<_, anyhow::Error>(json!({
                        "status":"ready", "scenario":name,
                        "plan_version":fleet.plan_version.to_string(),
                        "config_revision":fleet.config_revision.to_string(),
                    }));
                }
                Err(reason) => anyhow::ensure!(
                    tokio::time::Instant::now() < deadline,
                    "reset readiness timed out: {reason}"
                ),
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    .await;
    outcome.map(Json).map_err(|error| {
        tracing::error!(error=%error, "reset failed");
        ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "RESET_FAILED",
            message: "Reset did not reach observed readiness; inspect the logs and retry reset."
                .into(),
        }
    })
}

async fn proxy(
    State(app): State<App>,
    Path(path): Path<String>,
    uri: axum::http::Uri,
) -> ApiResult<Response> {
    let parts: Vec<_> = path.split('/').collect();
    let query = parts.first() == Some(&"continuous-models")
        && parts.get(1).is_some_and(|id| UI_QUERIES.contains(id))
        && (parts.len() == 2 || (parts.len() == 3 && parts[2] == "status"));
    // The browser binding checks the running graph and the SSE reaction's
    // entry; the UI reads component health from the running graph.
    let graph = path == "runtime" || path == "reactions/gpu-demo-ui";
    if !(query || graph) || uri.query().is_some() {
        return Err(ApiError::not_found("Read route not exposed"));
    }
    let url = format!("{}/api/v1/instances/gpu-demo/{path}", app.drasi);
    let response = app
        .client
        .get(url)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    let status = response.status();
    let data = response.bytes().await.map_err(anyhow::Error::from)?;
    Ok((
        status,
        [
            ("content-type", "application/json"),
            ("cache-control", "no-store"),
        ],
        data,
    )
        .into_response())
}
/// The read-only snapshot of one named UI output, served by the SSE reaction
/// next to its event stream. Only the nine UI outputs are exposed.
async fn snapshot(State(app): State<App>, Path(alias): Path<String>) -> ApiResult<Response> {
    if !UI_QUERIES.contains(&alias.as_str()) {
        return Err(ApiError::not_found("Snapshot route not exposed"));
    }
    let response = app
        .client
        .get(snapshot_url(&app.sse, &alias)?)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    let status = response.status();
    let mut headers = HeaderMap::new();
    for name in ["x-drasi-output-epoch", "x-drasi-output-position"] {
        if let Some(value) = response.headers().get(name) {
            headers.insert(name, value.clone());
        }
    }
    let data = response.bytes().await.map_err(anyhow::Error::from)?;
    headers.insert(
        "content-type",
        "application/json".parse().map_err(anyhow::Error::from)?,
    );
    headers.insert(
        "cache-control",
        "no-store".parse().map_err(anyhow::Error::from)?,
    );
    Ok((status, headers, data).into_response())
}
async fn events(State(app): State<App>) -> ApiResult<Response> {
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(anyhow::Error::from)?
        .get(&app.sse)
        .send()
        .await
        .map_err(anyhow::Error::from)?;
    if !response.status().is_success() {
        return Err(ApiError::from(anyhow::anyhow!(
            "SSE reaction returned {}",
            response.status()
        )));
    }
    Ok((
        StatusCode::OK,
        [
            ("content-type", "text/event-stream"),
            ("cache-control", "no-cache"),
            ("x-accel-buffering", "no"),
        ],
        Body::from_stream(
            response
                .bytes_stream()
                .take_until(shutdown_requested(app.shutdown.clone())),
        ),
    )
        .into_response())
}
async fn shutdown_requested(mut shutdown: watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            break;
        }
    }
}
async fn ready(State(app): State<App>) -> ApiResult<Json<Value>> {
    sqlx::query("SELECT 1").execute(&app.config).await?;
    match readiness(&app).await? {
        Ok(fleet) => Ok(Json(json!({
            "ready": true,
            "scenario": fleet.scenario,
            "plan_version": fleet.plan_version.to_string(),
            "config_revision": fleet.config_revision.to_string(),
        }))),
        Err(reason) => Err(ApiError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "GRAPH_NOT_READY",
            message: format!("The live graph is not ready: {reason}"),
        }),
    }
}
fn env(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("Missing {name}"))
}
async fn pool(name: &str) -> Result<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&env(name)?)
        .await?)
}
#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    if std::env::args().nth(1).as_deref() == Some("add-data-choices") {
        let added = db::add_data_choices(&pool("RESET_DATABASE_URL").await?).await?;
        println!("{}", json!({ "added": added }));
        return Ok(());
    }
    if std::env::args().nth(1).as_deref() == Some("init") {
        let owner = pool("DEMO_OWNER_URL").await?;
        db::initialize(&owner).await?;
        let password = env("RESET_PASSWORD")?;
        anyhow::ensure!(password.len() >= 32, "reset password is too short");
        let statement: String =
            sqlx::query_scalar("SELECT format('ALTER ROLE gpu_reset LOGIN PASSWORD %L', $1::text)")
                .bind(password)
                .fetch_one(&owner)
                .await?;
        sqlx::query(&statement).execute(&owner).await?;
        return Ok(());
    }
    let (shutdown, stopped) = watch::channel(false);
    let app = App {
        shutdown: stopped,
        config: pool("DATABASE_URL").await?,
        placements: pool("PLAN_DATABASE_URL").await?,
        reset: pool("RESET_DATABASE_URL").await?,
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()?,
        drasi: env("DRASI_API_URL")?,
        sse: env("DRASI_SSE_URL")?,
        origin: env("PUBLIC_ORIGIN")?,
        token: env("INTERNAL_TOKEN")?,
        csrf: Uuid::new_v4().to_string(),
        ready_timeout: READY_TIMEOUT,
    };
    let listener = tokio::net::TcpListener::bind(env("LISTEN_ADDRESS")?).await?;
    axum::serve(listener, router(app))
        .with_graceful_shutdown(async move {
            if let Err(e) = gpu_control::shutdown_signal().await {
                tracing::error!(error=%e,"shutdown signal failed");
            }
            shutdown.send_replace(true);
        })
        .await?;
    Ok(())
}

fn router(app: App) -> Router {
    Router::new()
        .route(
            "/health/live",
            get(|| async { Json(json!({"status":"alive"})) }),
        )
        .route("/health/ready", get(ready))
        .route(
            "/api/csrf",
            get(|State(a): State<App>| async move { Json(json!({"token":a.csrf})) }),
        )
        .route("/api/:kind", post(create))
        .route("/api/:kind/:id", patch(update).delete(remove))
        .route("/api/gpus/:id/telemetry", patch(telemetry))
        .route("/api/:kind/:id/telemetry", patch(group_telemetry))
        .route("/api/demo/presets/:name", post(reset))
        .route(
            "/internal/placement-proposals",
            post(propose).layer(DefaultBodyLimit::max(PROPOSAL_LIMIT)),
        )
        .route("/api/v1/instances/gpu-demo/*path", get(proxy))
        .route("/events/gpu-demo", get(events))
        .route("/snapshot/:alias", get(snapshot))
        .fallback_service(ServeDir::new("ui/dist"))
        .layer(DefaultBodyLimit::max(256 * 1024))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_contracts::policy::reference_decisions;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    const TOKEN: &str = "test-internal-token";
    const ORIGIN: &str = "http://localhost:5400";
    const CSRF: &str = "test-csrf";

    /// A pool of a database that is not there.
    fn absent_database() -> Result<PgPool> {
        Ok(PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(250))
            .connect_lazy("postgres://lab@127.0.0.1:1/lab")?)
    }

    /// A control service whose graph, the management API and the SSE
    /// reaction's snapshots, is served at `graph`.
    fn service(config: PgPool, placements: PgPool, reset: PgPool, graph: &str) -> App {
        App {
            shutdown: watch::channel(false).1,
            config,
            placements,
            reset,
            client: reqwest::Client::new(),
            drasi: graph.into(),
            sse: format!("{graph}/events/gpu-demo?since=0"),
            origin: ORIGIN.into(),
            token: TOKEN.into(),
            csrf: CSRF.into(),
            ready_timeout: Duration::from_secs(5),
        }
    }

    /// The management API's listing of a graph whose components run.
    async fn running() -> Json<Value> {
        Json(json!({"data": {"running": true, "components": [
            {"name": "postgres", "role": "source", "status": "Running"},
            {"name": "ui-status", "role": "continuousModel", "continuousQuery": true, "status": "Running"},
            {"name": "gpu-demo-ui", "role": "reaction", "status": "Running"},
        ]}}))
    }
    const RUNTIME: &str = "/api/v1/instances/gpu-demo/runtime";

    /// Serves `router` on a free local port and returns its origin.
    async fn serve(router: Router) -> Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(format!("http://{address}"))
    }

    fn refused(error: ApiError) -> anyhow::Error {
        anyhow::anyhow!("{error:?}")
    }

    #[tokio::test]
    async fn sse_shutdown_observes_existing_and_future_requests() {
        let (shutdown, stopped) = watch::channel(false);
        let pending = tokio::spawn(shutdown_requested(stopped.clone()));
        shutdown.send_replace(true);
        tokio::time::timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), shutdown_requested(stopped))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_proposal_needs_the_internal_token_and_a_readable_body() -> Result<()> {
        let app = service(
            absent_database()?,
            absent_database()?,
            absent_database()?,
            "http://127.0.0.1:1",
        );
        let origin = serve(router(app)).await?;
        let client = reqwest::Client::new();
        let post = |body: String| {
            client
                .post(format!("{origin}/internal/placement-proposals"))
                .body(body)
        };
        async fn answer(request: reqwest::RequestBuilder) -> Result<(StatusCode, Value)> {
            let response = request.send().await?;
            let status = response.status();
            let body: Value = response.json().await?;
            Ok((status, body["code"].clone()))
        }
        let forbidden = (StatusCode::FORBIDDEN, json!("FORBIDDEN"));
        let unreadable = (StatusCode::BAD_REQUEST, json!("INVALID_REQUEST"));
        let valid = json!({"status": "infeasible", "config_revision": "3", "plan_version": 1});

        // Only the internal token opens the route, and never from a browser.
        assert_eq!(answer(post(valid.to_string())).await?, forbidden);
        assert_eq!(
            answer(
                post(valid.to_string())
                    .header("origin", ORIGIN)
                    .header("x-csrf-token", CSRF)
            )
            .await?,
            forbidden
        );
        assert_eq!(
            answer(
                post(valid.to_string())
                    .bearer_auth(TOKEN)
                    .header("origin", ORIGIN)
            )
            .await?,
            forbidden
        );
        assert_eq!(
            answer(post(valid.to_string()).bearer_auth("other")).await?,
            forbidden
        );

        // A body that cannot be read is the sender's permanent error.
        for body in [
            "not json".to_owned(),
            "{}".to_owned(),
            json!({"status": "optimal", "config_revision": -1, "plan_version": 0}).to_string(),
            json!({"status": "optimal", "config_revision": 1}).to_string(),
            json!({"status": "optimal", "config_revision": 1, "plan_version": 1,
                "assignments": [{"workload_id": "w", "replica_index": 0, "gpu_id": "g"}]})
            .to_string(),
            // Larger than a command may be, and still read.
            json!({"padding": "a".repeat(300 * 1024)}).to_string(),
        ] {
            assert_eq!(answer(post(body).bearer_auth(TOKEN)).await?, unreadable);
        }

        // A proposal that can be read and cannot be evaluated is the service's
        // failure, which the sender retries.
        assert_eq!(
            answer(post(valid.to_string()).bearer_auth(TOKEN)).await?,
            (StatusCode::SERVICE_UNAVAILABLE, json!("OPERATION_FAILED"))
        );

        // The service has no other internal route.
        let old = client
            .post(format!("{origin}/internal/placement-plans"))
            .bearer_auth(TOKEN)
            .body(valid.to_string())
            .send()
            .await?;
        assert!(old.status().is_client_error());
        let live = client.get(format!("{origin}/health/live")).send().await?;
        assert_eq!(live.status(), StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn readiness_reads_each_snapshot_beside_the_event_stream() -> Result<()> {
        async fn snapshot(Path(alias): Path<String>) -> Response {
            match alias.as_str() {
                "ui-decisions" => StatusCode::NOT_FOUND.into_response(),
                "ui-policy" => Json(json!({"rows": []})).into_response(),
                _ => Json(json!([{"operation": "ADD", "after": {"query": alias}}])).into_response(),
            }
        }
        let snapshots = Router::new().route("/snapshot/:alias", get(snapshot));
        // Without the listing of the running graph nothing else is asked.
        let origin = serve(snapshots.clone()).await?;
        let app = service(
            absent_database()?,
            absent_database()?,
            absent_database()?,
            &origin,
        );
        assert_eq!(
            readiness(&app).await?.unwrap_err(),
            "the listing of the running graph is unavailable"
        );

        let origin = serve(snapshots.route(RUNTIME, get(running))).await?;
        let app = service(
            absent_database()?,
            absent_database()?,
            absent_database()?,
            &origin,
        );
        assert_eq!(
            snapshot_rows(&app, "ui-status").await,
            Ok(vec![json!({"query": "ui-status"})])
        );
        for query in ["ui-decisions", "ui-policy"] {
            assert_eq!(
                snapshot_rows(&app, query).await,
                Err(format!("the {query} snapshot is unavailable"))
            );
        }
        // A missing snapshot is "not ready", and the database is not asked.
        let reason = readiness(&app).await?.unwrap_err();
        assert!(reason.ends_with("snapshot is unavailable"), "{reason}");
        Ok(())
    }

    /// A stand-in for the graph: the rows its UI queries show once they have
    /// caught up with the database, or inputs that are not ready.
    #[derive(Clone)]
    struct Graph {
        database: PgPool,
        stalled: Arc<AtomicBool>,
    }

    async fn mirror(
        State(graph): State<Graph>,
        Path(alias): Path<String>,
    ) -> ApiResult<Json<Value>> {
        let mut conn = graph.database.acquire().await?;
        let fleet = db::fleet_state(&mut conn)
            .await?
            .context("fleet state is not initialized")?;
        let config = db::configuration(&mut conn).await?;
        let version = fleet.plan_version.to_string();
        let rows = match alias.as_str() {
            "ui-status" => vec![json!({
                "inputs_ready": !graph.stalled.load(Ordering::SeqCst),
                "config_revision": fleet.config_revision.to_string(),
                "scenario": fleet.scenario, "scheduling_signature": "solved",
            })],
            "ui-resilience" => vec![json!({
                "status": "current", "scheduling_signature": "solved",
                "placement_status": "optimal",
            })],
            "ui-workloads" => config
                .workloads
                .values()
                .map(|w| {
                    json!({
                        "name": w.name, "replicas": w.replicas,
                        "ready_replicas": w.replicas, "suspended_replicas": 0,
                    })
                })
                .collect(),
            "ui-placements" => vec![json!({
                "status": "confirmed", "desired_plan_version": version,
                "applied_plan_version": version, "confirmed_plan_version": version,
                "scheduling_signature": "solved",
            })],
            _ => vec![],
        };
        Ok(Json(
            rows.into_iter()
                .map(|row| json!({ "after": row }))
                .collect(),
        ))
    }

    async fn fleet(pool: &PgPool) -> Result<FleetState> {
        db::fleet_state(&mut *pool.acquire().await?)
            .await?
            .context("fleet state is not initialized")
    }

    /// The body the graph posts for `assignments` once every part of it
    /// reflects the database.
    fn proposal(
        fleet: &FleetState,
        config: &Configuration,
        status: &str,
        assignments: &[Assignment],
    ) -> Value {
        json!({
            "status": status,
            "detail": "",
            "scheduling_signature": format!("signature-{}", fleet.config_revision),
            "config_revision": fleet.config_revision,
            "plan_version": fleet.plan_version.to_string(),
            "assignments": assignments.iter().map(|a| json!({
                "workload_id": a.workload_id, "replica_index": a.replica_index, "gpu_id": a.gpu_id,
            })).collect::<Vec<_>>(),
            "capacities": fixtures::baseline_capacities(config).into_values().map(|c| json!({
                "gpu_id": c.gpu_id, "eligible": c.eligible,
                "memory_mib": c.memory_mib, "compute_units": c.compute_units,
            })).collect::<Vec<_>>(),
            "policy": reference_decisions(config, "sha256:test-bundle").into_iter().map(|d| json!({
                "id": d.id, "workload_id": d.workload_id, "cluster_id": d.cluster_id,
                "context_key": d.context_key, "authorization": d.authorization,
                "reasons": d.reasons, "status": d.status, "error": d.error,
                "policy_hash": d.policy_hash,
            })).collect::<Vec<_>>(),
            "added_by_the_reaction": true,
        })
    }

    async fn submit(app: &App, body: &Value) -> Result<Value> {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {TOKEN}").parse()?);
        let Json(answer) = propose(State(app.clone()), headers, Bytes::from(body.to_string()))
            .await
            .map_err(refused)?;
        Ok(answer)
    }

    async fn scalar<T>(pool: &PgPool, sql: &str) -> Result<T>
    where
        T: for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres> + Send + Unpin,
    {
        Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
    }

    const LAST_DECISION: &str = "SELECT to_jsonb(d) - 'recorded_at' - 'sequence'
        FROM placement_decisions d ORDER BY sequence DESC LIMIT 1";
    const LAST_EVENT: &str = "SELECT to_jsonb(e) - 'time_ms' - 'sequence' - 'event_id'
        FROM fleet_events e ORDER BY sequence DESC LIMIT 1";
    const DECISIONS: &str = "SELECT count(*) FROM placement_decisions";
    const MOVES: &str = "SELECT coalesce(jsonb_agg(to_jsonb(m) - 'decision_id' - 'fleet_id'), '[]')
        FROM placement_decision_moves m
        WHERE decision_id = (SELECT decision_id FROM placement_decisions
                             ORDER BY sequence DESC LIMIT 1)";
    /// The row versions of the saved plan: a row that is written again
    /// changes its entry.
    const PLAN_ROWS: &str = "SELECT coalesce(jsonb_agg(jsonb_build_array(
            workload_id, replica_index, xmin::text) ORDER BY workload_id, replica_index), '[]')
        FROM gpu_plan_assignments";

    #[tokio::test]
    #[ignore = "requires dedicated gpu_demo_test database and DEMO_TEST_* URLs"]
    async fn postgres_commands_roles_proposals_and_scenarios() -> Result<()> {
        let owner = pool("DEMO_TEST_OWNER_URL").await?;
        let name: String = scalar(&owner, "SELECT current_database()").await?;
        anyhow::ensure!(
            name == "gpu_demo_test",
            "refusing to run destructive integration setup on another database"
        );
        db::initialize(&owner).await?;
        let seeded = fleet(&owner).await?;
        db::initialize(&owner).await?;
        assert_eq!(
            fleet(&owner).await?,
            seeded,
            "initializing again changes nothing"
        );

        let config_pool = pool("DEMO_TEST_CONFIG_URL").await?;
        let plan_pool = pool("DEMO_TEST_PLAN_URL").await?;
        let reset_pool = pool("DEMO_TEST_RESET_URL").await?;
        let graph = Graph {
            database: owner.clone(),
            stalled: Arc::default(),
        };
        let origin = serve(
            Router::new()
                .route("/snapshot/:alias", get(mirror))
                .with_state(graph.clone())
                .route(RUNTIME, get(running)),
        )
        .await?;
        let app = service(
            config_pool.clone(),
            plan_pool.clone(),
            reset_pool.clone(),
            &origin,
        );
        let mut browser = HeaderMap::new();
        browser.insert("origin", ORIGIN.parse()?);
        browser.insert("x-csrf-token", CSRF.parse()?);
        let mut conn = owner.acquire().await?;

        // A scenario load is one transaction of the reset role: the fixture,
        // its plan as the next version, one decision and one event.
        let Json(loaded) = reset(
            State(app.clone()),
            Path("fragmentation".into()),
            browser.clone(),
        )
        .await
        .map_err(refused)?;
        let state = fleet(&owner).await?;
        assert_eq!(
            loaded,
            json!({
                "status": "ready", "scenario": "fragmentation",
                "plan_version": (seeded.plan_version + 1).to_string(),
                "config_revision": state.config_revision.to_string(),
            })
        );
        assert_eq!(state.scenario, "fragmentation");
        assert_eq!(state.plan_version, seeded.plan_version + 1);
        assert!(state.plan_is_current() && state.config_revision > seeded.config_revision);
        let summary = format!(
            "Plan v{} was loaded with the fragmentation scenario.",
            state.plan_version
        );
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, 1);
        assert_eq!(
            scalar::<Value>(&owner, LAST_DECISION).await?,
            json!({
                "decision_id": state.plan_decision_id, "fleet_id": "demo",
                "stage": "committed", "outcome": "feasible",
                "plan_version": state.plan_version, "config_revision": state.config_revision,
                "scheduling_signature": "", "summary": summary,
                "reason_codes": ["fixture-setup"],
                "moved_replicas": null, "new_replicas": null, "retained_replicas": null,
                "pre_plan_free_memory_mib": null, "pre_plan_largest_gap_mib": null,
            })
        );
        assert_eq!(
            scalar::<Value>(
                &owner,
                "SELECT jsonb_agg(to_jsonb(e) - 'time_ms' - 'sequence'
                     || jsonb_build_object('numbered', event_id = 'db/' || sequence,
                                           'timed', time_ms > 1700000000000))
                 FROM fleet_events e"
            )
            .await?,
            json!([{
                "fleet_id": "demo", "component": "control", "kind": "scenario-loaded",
                "message": summary, "decision_id": state.plan_decision_id,
                "plan_version": state.plan_version, "numbered": true, "timed": true,
                "event_id": scalar::<String>(&owner, "SELECT event_id FROM fleet_events").await?,
            }])
        );
        let config = db::configuration(&mut conn).await?;
        let saved = db::assignments(&mut conn).await?;
        assert_eq!(
            saved.len(),
            config
                .workloads
                .values()
                .map(|w| w.replicas as usize)
                .sum::<usize>()
        );
        assert_eq!(
            scalar::<i64>(&owner, "SELECT count(*) FROM placement_decision_moves").await?,
            0
        );

        // An unknown scenario changes nothing.
        let error = reset(State(app.clone()), Path("other".into()), browser.clone())
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(fleet(&owner).await?, state);

        // A graph that does not catch up fails the reset; the scenario is
        // loaded all the same, and readiness says what is missing.
        graph.stalled.store(true, Ordering::SeqCst);
        let impatient = App {
            ready_timeout: Duration::from_millis(600),
            ..app.clone()
        };
        let error = reset(State(impatient), Path("regional".into()), browser.clone())
            .await
            .unwrap_err();
        assert_eq!(
            (error.status, error.code),
            (StatusCode::SERVICE_UNAVAILABLE, "RESET_FAILED")
        );
        let state = fleet(&owner).await?;
        assert_eq!(state.scenario, "regional-boundary");
        assert_eq!(state.plan_version, seeded.plan_version + 2);
        let error = ready(State(app.clone())).await.unwrap_err();
        assert_eq!(
            (error.status, error.code, error.message.as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "GRAPH_NOT_READY",
                "The live graph is not ready: ui-status reports inputs that are not ready"
            )
        );
        graph.stalled.store(false, Ordering::SeqCst);
        let Json(health) = ready(State(app.clone())).await.map_err(refused)?;
        assert_eq!(
            health,
            json!({
                "ready": true, "scenario": "regional-boundary",
                "plan_version": state.plan_version.to_string(),
                "config_revision": state.config_revision.to_string(),
            })
        );
        let Json(loaded) = reset(State(app.clone()), Path("baseline".into()), browser.clone())
            .await
            .map_err(refused)?;
        assert_eq!(loaded["scenario"], "baseline");

        // The data choices are added once, together or not at all.
        let catalog = fixtures::data_catalog();
        let remove_choices = "WITH d AS (DELETE FROM data_profiles
                 WHERE data_profile_id = 'customer-eu-documents')
             DELETE FROM placement_policies WHERE policy_id = 'customer-eu-processing'";
        assert!(db::add_data_choices(&reset_pool).await?.is_empty());
        sqlx::query(remove_choices).execute(&mut *conn).await?;
        assert_eq!(
            db::add_data_choices(&reset_pool).await?,
            vec![
                "policy/customer-eu-processing",
                "data/customer-eu-documents"
            ]
        );
        let config = db::configuration(&mut conn).await?;
        assert_eq!(config.policies, catalog.policies);
        assert_eq!(config.data_profiles, catalog.data_profiles);
        assert!(db::add_data_choices(&reset_pool).await?.is_empty());
        sqlx::query(remove_choices).execute(&mut *conn).await?;
        let mut conflicting = catalog.data_profiles["demo-open"].clone();
        conflicting.data_profile_id = "customer-eu-documents".into();
        db::insert(&mut conn, Table::Data, &conflicting).await?;
        let before_conflict = db::configuration(&mut conn).await?;
        assert!(db::add_data_choices(&reset_pool)
            .await
            .unwrap_err()
            .to_string()
            .contains("different facts"));
        assert_eq!(
            db::configuration(&mut conn).await?,
            before_conflict,
            "failed additions roll back together"
        );
        let mut tx = owner.begin().await?;
        db::load_scenario(&mut tx, "baseline").await?;
        tx.commit().await?;

        // Revisions count changes only; identities do not change; each role
        // writes its own tables.
        let config = db::configuration(&mut conn).await?;
        assert_eq!(config.gpus.len(), 6);
        assert_eq!(
            db::rows::<Settings>(&mut conn, Table::Settings)
                .await?
                .len(),
            6
        );
        let gpu = config.gpus.values().next().context("no GPU")?.clone();
        let state = fleet(&owner).await?;
        let before: Value =
            sqlx::query_scalar("SELECT to_jsonb(g) FROM gpu_inventory g WHERE gpu_id=$1")
                .bind(gpu.gpu_id)
                .fetch_one(&mut *conn)
                .await?;
        sqlx::query(
            "UPDATE gpu_inventory SET name=name,revision=999,updated_at=now() WHERE gpu_id=$1",
        )
        .bind(gpu.gpu_id)
        .execute(&mut *conn)
        .await?;
        let after: Value =
            sqlx::query_scalar("SELECT to_jsonb(g) FROM gpu_inventory g WHERE gpu_id=$1")
                .bind(gpu.gpu_id)
                .fetch_one(&mut *conn)
                .await?;
        assert_eq!(
            before, after,
            "no-op updates must not bump revisions or timestamps"
        );
        assert_eq!(
            fleet(&owner).await?,
            state,
            "no-op updates must not count as configuration changes"
        );
        for (role, pool, statement) in [
            (
                "owner",
                &owner,
                "UPDATE gpu_inventory SET host_id = 'renamed'",
            ),
            (
                "owner",
                &owner,
                "UPDATE regional_clusters SET region = 'eastus'",
            ),
            (
                "owner",
                &owner,
                "UPDATE fleet_state SET plan_version = plan_version - 1",
            ),
            (
                "owner",
                &owner,
                "UPDATE fleet_state SET config_revision = config_revision - 1",
            ),
            (
                "config",
                &config_pool,
                "UPDATE gpu_plan_assignments SET gpu_id = gpu_id",
            ),
            (
                "config",
                &config_pool,
                "UPDATE fleet_state SET plan_version = plan_version + 1",
            ),
            (
                "config",
                &config_pool,
                "UPDATE fleet_state SET config_revision = config_revision + 1",
            ),
            ("config", &config_pool, "DELETE FROM placement_decisions"),
            (
                "config",
                &config_pool,
                "INSERT INTO fleet_events (component, kind, message) VALUES ('a', 'b', 'c')",
            ),
            ("plan", &plan_pool, "DELETE FROM gpu_inventory"),
            (
                "plan",
                &plan_pool,
                "UPDATE gpu_telemetry SET powered_on = false",
            ),
            (
                "plan",
                &plan_pool,
                "UPDATE fleet_state SET config_revision = config_revision + 1",
            ),
            (
                "plan",
                &plan_pool,
                "UPDATE fleet_state SET scenario = 'other'",
            ),
            ("plan", &plan_pool, "SELECT count(*) FROM command_receipts"),
            (
                "reset",
                &reset_pool,
                "UPDATE fleet_state SET config_revision = config_revision + 1",
            ),
            ("reset", &reset_pool, "DROP TABLE fleet_events"),
        ] {
            assert!(
                sqlx::query(statement).execute(pool).await.is_err(),
                "{role} role: {statement}"
            );
        }
        assert_eq!(fleet(&owner).await?, state);

        // Commands of the configuration role.
        let before_commands = state.config_revision;
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {TOKEN}").parse()?);
        headers.insert("idempotency-key", Uuid::new_v4().to_string().parse()?);
        let request = json!({"host_id":"inference-d","cluster_id":"eu-primary","hardware_profile_id":"h100-nvl-pair-v1"});
        let (first, retry) = tokio::join!(
            create(
                State(app.clone()),
                Path("hosts".into()),
                headers.clone(),
                Json(request.clone())
            ),
            create(
                State(app.clone()),
                Path("hosts".into()),
                headers.clone(),
                Json(request)
            )
        );
        let a = first.map_err(refused)?;
        let b = retry.map_err(refused)?;
        assert!(a.status().is_success() && b.status().is_success());
        assert_eq!(
            scalar::<i64>(
                &owner,
                "SELECT count(*) FROM gpu_inventory WHERE host_id='inference-d'"
            )
            .await?,
            2,
            "concurrent retries must not duplicate the ready worker"
        );
        assert_eq!(
            fleet(&owner).await?.config_revision,
            state.config_revision + 2,
            "each GPU row counts once; its telemetry settings do not"
        );
        let changed = create(State(app.clone()),Path("hosts".into()),headers.clone(),
            Json(json!({"host_id":"different","cluster_id":"eu-primary","hardware_profile_id":"h100-nvl-pair-v1"}))).await.unwrap_err();
        assert_eq!(changed.status, StatusCode::CONFLICT);

        let patch = || Patch {
            expected_revision: 1,
            changes: json!({"reporting_enabled":false}),
        };
        let (a, b) = tokio::join!(
            telemetry(
                State(app.clone()),
                Path(gpu.gpu_id.to_string()),
                headers.clone(),
                Json(patch())
            ),
            telemetry(
                State(app.clone()),
                Path(gpu.gpu_id.to_string()),
                headers.clone(),
                Json(patch())
            )
        );
        assert_eq!(
            usize::from(a.is_ok()) + usize::from(b.is_ok()),
            1,
            "one stale concurrent patch must be rejected"
        );
        let settings = db::rows::<Settings>(&mut conn, Table::Settings).await?;
        let changed = settings
            .iter()
            .find(|s| s.gpu_id == gpu.gpu_id)
            .context("no settings")?;
        assert_eq!(changed.revision, 2);
        assert!(!changed.reporting_enabled);
        let partial = GroupPatch {
            gpu_revisions: BTreeMap::from([(gpu.gpu_id, "2".into())]),
            changes: json!({"powered_on":false}),
        };
        let error = group_telemetry(
            State(app.clone()),
            Path(("hosts".into(), gpu.host_id.clone())),
            headers.clone(),
            Json(partial),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(
            settings,
            db::rows::<Settings>(&mut conn, Table::Settings).await?
        );
        assert_eq!(
            fleet(&owner).await?.config_revision,
            state.config_revision + 2,
            "telemetry settings are not configuration"
        );

        // A set column is a list of strings, stored sorted.
        let regions = |expected_revision, regions: Value| {
            update(
                State(app.clone()),
                Path(("policies".into(), "customer-eu-processing".into())),
                headers.clone(),
                Json(Patch {
                    expected_revision,
                    changes: json!({ "allowed_regions": regions }),
                }),
            )
        };
        let Json(patched) = regions(1, json!(["westeurope", "eastus"]))
            .await
            .map_err(refused)?;
        assert_eq!(
            patched,
            json!({"status":"committed","id":"customer-eu-processing","revision":"2"})
        );
        assert_eq!(
            scalar::<Vec<String>>(
                &owner,
                "SELECT allowed_regions FROM placement_policies
                 WHERE policy_id = 'customer-eu-processing'"
            )
            .await?,
            ["eastus", "westeurope"]
        );
        for invalid in [
            json!("westeurope"),
            json!(["westeurope", "westeurope"]),
            json!(["mars"]),
            json!(["*"]),
            json!([1]),
            json!(null),
        ] {
            let error = regions(2, invalid.clone()).await.unwrap_err();
            assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY, "{invalid}");
        }
        let state = fleet(&owner).await?;
        assert_eq!(state.config_revision, before_commands + 3);
        assert!(!state.plan_is_current());

        // Proposals of the graph, evaluated with the plan role.
        let config = db::configuration(&mut conn).await?;
        let saved = db::assignments(&mut conn).await?;
        let decisions = scalar::<i64>(&owner, DECISIONS).await?;
        let version = state.plan_version;
        let unchanged = json!({"decision_id": null, "plan_version": version.to_string()});

        let mut stale = proposal(&state, &config, "optimal", &saved);
        stale["config_revision"] = json!(state.config_revision - 1);
        let mut answer = submit(&app, &stale).await?;
        assert_eq!(answer["outcome"], "superseded");
        answer.as_object_mut().context("answer")?.remove("outcome");
        assert_eq!(answer, unchanged);

        let mut early = proposal(&state, &config, "optimal", &saved);
        early["policy"] = json!([]);
        let mut answer = submit(&app, &early).await?;
        assert_eq!(answer["outcome"], "waiting");
        answer.as_object_mut().context("answer")?.remove("outcome");
        assert_eq!(answer, unchanged);
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, decisions);
        assert_eq!(fleet(&owner).await?, state);

        // The same solution for a newer configuration is a new plan version
        // that rewrites no assignment.
        let rows = scalar::<Value>(&owner, PLAN_ROWS).await?;
        let again = proposal(&state, &config, "optimal", &saved);
        let answer = submit(&app, &again).await?;
        let state = fleet(&owner).await?;
        assert_eq!(
            answer,
            json!({
                "outcome": "committed", "decision_id": state.plan_decision_id,
                "plan_version": (version + 1).to_string(),
            })
        );
        assert_eq!(state.plan_version, version + 1);
        assert!(state.plan_is_current());
        assert_eq!(scalar::<Value>(&owner, PLAN_ROWS).await?, rows);
        let summary = format!(
            "Plan v{} places {} replicas: 0 existing replicas moved and 0 new replicas placed.",
            state.plan_version,
            saved.len()
        );
        let decision = scalar::<Value>(&owner, LAST_DECISION).await?;
        assert_eq!(
            decision,
            json!({
                "decision_id": state.plan_decision_id, "fleet_id": "demo",
                "stage": "committed", "outcome": "feasible",
                "plan_version": state.plan_version, "config_revision": state.config_revision,
                "scheduling_signature": again["scheduling_signature"], "summary": summary,
                "reason_codes": ["scheduling-input-changed"],
                "moved_replicas": 0, "new_replicas": 0, "retained_replicas": saved.len(),
                "pre_plan_free_memory_mib": decision["pre_plan_free_memory_mib"],
                "pre_plan_largest_gap_mib": decision["pre_plan_largest_gap_mib"],
            })
        );
        assert!(decision["pre_plan_free_memory_mib"].as_u64() > Some(0));
        assert_eq!(scalar::<Value>(&owner, MOVES).await?, json!([]));
        assert_eq!(
            scalar::<Value>(&owner, LAST_EVENT).await?,
            json!({
                "fleet_id": "demo", "component": "control", "kind": "committed",
                "message": summary, "decision_id": state.plan_decision_id,
                "plan_version": state.plan_version,
            })
        );

        // Delivered again it is superseded; solved again it is current, also
        // as the reaction posts it.
        assert_eq!(submit(&app, &again).await?["outcome"], "superseded");
        let current = proposal(&state, &config, "optimal", &saved);
        let answer = json!({
            "outcome": "current", "decision_id": state.plan_decision_id,
            "plan_version": state.plan_version.to_string(),
        });
        assert_eq!(submit(&app, &current).await?, answer);
        let posted = reqwest::Client::new()
            .post(format!(
                "{}/internal/placement-proposals",
                serve(router(app.clone())).await?
            ))
            .bearer_auth(TOKEN)
            .json(&current)
            .send()
            .await?;
        assert_eq!(posted.status(), StatusCode::OK);
        assert_eq!(posted.json::<Value>().await?, answer);
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, decisions + 1);
        assert_eq!(fleet(&owner).await?, state);

        // A solution that moves one replica to the new worker writes that row.
        let target = config
            .gpus
            .values()
            .find(|g| g.host_id == "inference-d")
            .context("no new GPU")?
            .gpu_id;
        let mut moved = saved.clone();
        let source = moved[0].gpu_id;
        moved[0].gpu_id = target;
        let rows = scalar::<Value>(&owner, PLAN_ROWS).await?;
        let answer = submit(&app, &proposal(&state, &config, "optimal", &moved)).await?;
        assert_eq!(answer["outcome"], "committed");
        let state = fleet(&owner).await?;
        assert_eq!(state.plan_version, version + 2);
        let mut expected = moved.clone();
        expected.sort();
        assert_eq!(db::assignments(&mut conn).await?, expected);
        assert_eq!(
            scalar::<Value>(&owner, MOVES).await?,
            json!([{
                "replica_id": format!("{}/{}", moved[0].workload_id, moved[0].replica_index),
                "from_gpu_id": source, "to_gpu_id": target,
                "reason": "moved-for-complete-feasible-plan",
            }])
        );
        let decision = scalar::<Value>(&owner, LAST_DECISION).await?;
        assert_eq!(
            (
                &decision["moved_replicas"],
                &decision["new_replicas"],
                &decision["retained_replicas"]
            ),
            (&json!(1), &json!(0), &json!(saved.len() - 1))
        );
        let rewritten = scalar::<Value>(&owner, PLAN_ROWS).await?;
        let differing = rows
            .as_array()
            .into_iter()
            .flatten()
            .zip(rewritten.as_array().into_iter().flatten())
            .filter(|(before, after)| before != after)
            .count();
        assert_eq!(differing, 1, "only the moved replica's row is written");

        // No complete plan: a diagnostic, recorded once, and the plan stays.
        let decisions = scalar::<i64>(&owner, DECISIONS).await?;
        let infeasible = proposal(&state, &config, "infeasible", &[]);
        let answer = submit(&app, &infeasible).await?;
        let recorded = scalar::<Value>(&owner, LAST_DECISION).await?;
        assert_eq!(
            answer,
            json!({
                "outcome": "infeasible", "decision_id": recorded["decision_id"],
                "plan_version": state.plan_version.to_string(),
            })
        );
        assert_eq!(
            recorded,
            json!({
                "decision_id": recorded["decision_id"], "fleet_id": "demo",
                "stage": "diagnostic", "outcome": "infeasible",
                "plan_version": null, "config_revision": state.config_revision,
                "scheduling_signature": infeasible["scheduling_signature"],
                "summary": gpu_control::proposal::INFEASIBLE,
                "reason_codes": ["no-complete-plan"],
                "moved_replicas": null, "new_replicas": null, "retained_replicas": null,
                "pre_plan_free_memory_mib": null, "pre_plan_largest_gap_mib": null,
            })
        );
        assert_eq!(
            scalar::<Value>(&owner, LAST_EVENT).await?,
            json!({
                "fleet_id": "demo", "component": "control", "kind": "infeasible",
                "message": gpu_control::proposal::INFEASIBLE,
                "decision_id": recorded["decision_id"], "plan_version": null,
            })
        );
        assert_eq!(submit(&app, &infeasible).await?, answer);
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, decisions + 1);
        assert_eq!(fleet(&owner).await?, state);

        // Any other status is an unknown diagnostic with the solver's text.
        let mut limit = proposal(&state, &config, "limit", &[]);
        limit["detail"] = json!("time limit reached");
        let answer = submit(&app, &limit).await?;
        assert_eq!(answer["outcome"], "unknown");
        let recorded = scalar::<Value>(&owner, LAST_DECISION).await?;
        assert_eq!(
            (
                &recorded["stage"],
                &recorded["outcome"],
                &recorded["summary"],
                &recorded["reason_codes"]
            ),
            (
                &json!("diagnostic"),
                &json!("unknown"),
                &json!("time limit reached"),
                &json!(["solver-unknown"])
            )
        );
        assert_eq!(
            scalar::<Value>(&owner, LAST_EVENT).await?["kind"],
            "solver-unknown"
        );
        assert_eq!(submit(&app, &limit).await?, answer);
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, decisions + 2);

        // A solution that names a GPU the database does not have waits for
        // the solver's next answer: nothing is recorded.
        let mut foreign = expected.clone();
        foreign[0].gpu_id = Uuid::new_v4();
        let foreign = proposal(&state, &config, "optimal", &foreign);
        assert_eq!(
            submit(&app, &foreign).await?,
            json!({
                "outcome": "waiting", "decision_id": null,
                "plan_version": state.plan_version.to_string(),
            })
        );
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, decisions + 2);
        assert_eq!(fleet(&owner).await?, state);
        assert_eq!(db::assignments(&mut conn).await?, expected);

        // A deleted workload leaves the plan as it is until the next plan,
        // and a new workload's replicas are new in it.
        let (workload, revision) = config
            .workloads
            .values()
            .map(|w| (w.workload_id, w.revision))
            .next()
            .context("no workload")?;
        let mut conditional = headers.clone();
        conditional.insert("if-match", format!("\"{revision}\"").parse()?);
        remove(
            State(app.clone()),
            Path(("workloads".into(), workload.to_string())),
            conditional,
        )
        .await
        .map_err(refused)?;
        assert_eq!(db::assignments(&mut conn).await?, expected);
        let mut headers = headers.clone();
        headers.insert("idempotency-key", Uuid::new_v4().to_string().parse()?);
        create(
            State(app.clone()),
            Path("workloads".into()),
            headers.clone(),
            Json(json!({
                "name": "added", "profile_id": "embeddings-v1", "data_profile_id": "demo-open",
                "purpose": "demo", "replicas": 1, "spread_across_domains": false,
            })),
        )
        .await
        .map_err(refused)?;
        let state = fleet(&owner).await?;
        let config = db::configuration(&mut conn).await?;
        let added = config
            .workloads
            .values()
            .find(|w| w.name == "added")
            .context("no added workload")?;
        let spare = config
            .gpus
            .values()
            .find(|g| g.host_id == "inference-d" && g.gpu_id != target)
            .context("no spare GPU")?
            .gpu_id;
        let mut next: Vec<_> = expected
            .iter()
            .filter(|a| a.workload_id != workload)
            .cloned()
            .collect();
        next.push(Assignment::new(added, 0, spare));
        next.sort();
        let answer = submit(&app, &proposal(&state, &config, "optimal", &next)).await?;
        assert_eq!(answer["outcome"], "committed");
        assert_eq!(db::assignments(&mut conn).await?, next);
        assert_eq!(
            scalar::<Value>(&owner, MOVES).await?,
            json!([{
                "replica_id": format!("{}/0", added.workload_id),
                "from_gpu_id": null, "to_gpu_id": spare, "reason": "new-replica",
            }])
        );
        let decision = scalar::<Value>(&owner, LAST_DECISION).await?;
        assert_eq!(
            (
                &decision["moved_replicas"],
                &decision["new_replicas"],
                &decision["retained_replicas"]
            ),
            (&json!(0), &json!(1), &json!(next.len() - 1))
        );

        // Both histories keep their most recent rows only.
        let state = fleet(&owner).await?;
        for round in 0..(db::EVENT_HISTORY + 2) {
            let status = if round % 2 == 0 {
                "infeasible"
            } else {
                "error"
            };
            let answer = submit(&app, &proposal(&state, &config, status, &[])).await?;
            assert!(!answer["decision_id"].is_null());
        }
        assert_eq!(
            scalar::<i64>(&owner, DECISIONS).await?,
            db::DECISION_HISTORY
        );
        assert_eq!(
            scalar::<i64>(&owner, "SELECT count(*) FROM fleet_events").await?,
            db::EVENT_HISTORY
        );
        assert_eq!(fleet(&owner).await?, state);

        // The next scenario starts both histories again and keeps counting
        // plan versions.
        let Json(loaded) = reset(State(app.clone()), Path("regional".into()), browser)
            .await
            .map_err(refused)?;
        assert_eq!(loaded["scenario"], "regional-boundary");
        assert_eq!(loaded["plan_version"], (state.plan_version + 1).to_string());
        assert_eq!(scalar::<i64>(&owner, DECISIONS).await?, 1);
        assert_eq!(
            scalar::<i64>(&owner, "SELECT count(*) FROM fleet_events").await?,
            1
        );
        let state = fleet(&owner).await?;
        assert!(state.plan_is_current());
        assert_eq!(db::configuration(&mut conn).await?.gpus.len(), 14);
        Ok(())
    }
}
