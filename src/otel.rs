//! In-process OTLP/HTTP JSON receiver and helpers for reading OTLP JSON.
//!
//! Each incoming request is split into one row per log record (logs) or per
//! metric and session (metrics). Every row keeps the OTLP JSON envelope
//! (`resourceLogs` / `resourceMetrics` with the resource and scope), so a
//! stored `payload_json` is still a valid OTLP payload, and `event_name` and
//! `agent_session_id` can be indexed per row.

use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::db::{self, Agent, NewEvent, Signal};

/// Attribute keys that carry the agent's session id, in priority order.
/// Claude Code uses `session.id`; Codex uses `conversation.id`.
const SESSION_KEYS: &[&str] = &["session.id", "conversation.id", "thread.id", "thread_id"];

/// Exporters batch; leave room for large batches.
const BODY_LIMIT: usize = 64 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Reading OTLP JSON
// ---------------------------------------------------------------------------

/// Converts an OTLP `AnyValue` (`{"stringValue": ..}` etc.) to a string.
/// Numbers and booleans are stringified; arrays and maps become JSON text.
pub fn any_value_string(v: &Value) -> Option<String> {
    let obj = v.as_object()?;
    if let Some(s) = obj.get("stringValue").and_then(Value::as_str) {
        return Some(s.to_owned());
    }
    // int64 is a JSON string per the OTLP JSON mapping, but accept numbers too.
    for key in ["intValue", "doubleValue"] {
        match obj.get(key) {
            Some(Value::String(s)) => return Some(s.clone()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    if let Some(b) = obj.get("boolValue").and_then(Value::as_bool) {
        return Some(b.to_string());
    }
    if let Some(arr) = obj.get("arrayValue") {
        return Some(arr.to_string());
    }
    if let Some(kv) = obj.get("kvlistValue") {
        return Some(kv.to_string());
    }
    None
}

/// Looks up `key` in an OTLP attribute list (`[{"key": .., "value": ..}]`).
pub fn attr<'a>(attrs: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    attrs?
        .as_array()?
        .iter()
        .find(|kv| kv.get("key").and_then(Value::as_str) == Some(key))?
        .get("value")
}

pub fn attr_str(attrs: Option<&Value>, key: &str) -> Option<String> {
    attr(attrs, key).and_then(any_value_string)
}

/// Numeric attribute; Claude Code sends numbers as strings.
pub fn attr_f64(attrs: Option<&Value>, key: &str) -> Option<f64> {
    attr_str(attrs, key)?.trim().parse().ok()
}

pub fn attr_bool(attrs: Option<&Value>, key: &str) -> Option<bool> {
    match attr_str(attrs, key)?.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

/// Parses an OTLP `fixed64` nanosecond timestamp (string or number). 0 means unset.
pub fn unix_nanos(v: Option<&Value>) -> Option<i64> {
    let n = match v? {
        Value::String(s) => s.parse::<i64>().ok()?,
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        _ => return None,
    };
    (n > 0).then_some(n)
}

fn session_id(attr_lists: &[Option<&Value>]) -> Option<String> {
    SESSION_KEYS.iter().find_map(|key| {
        attr_lists
            .iter()
            .find_map(|attrs| attr_str(*attrs, key))
            .filter(|s| !s.is_empty())
    })
}

/// Event-name prefix each agent uses.
pub fn event_prefix(agent: Agent) -> &'static str {
    match agent {
        Agent::Claude => "claude_code.",
        Agent::Codex => "codex.",
        Agent::Other => "",
    }
}

/// A dotted identifier such as `codex.tool_result` (no spaces, paths or colons).
fn is_event_identifier(s: &str) -> bool {
    s.contains('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Resolves a log record's event name, e.g. `claude_code.api_request`.
///
/// Sources, in order: an `event.name` attribute that is already qualified
/// (Codex), the OTLP `eventName` field when it is an identifier (Codex fills
/// it with a tracing call site such as `event otel/src/...rs:763`, which is
/// skipped), a qualified string body, and finally the `event.name` attribute
/// prefixed with the agent's namespace (Claude Code: `user_prompt`).
/// See docs/otel-events.md.
pub fn log_event_name(record: &Value, agent: Agent) -> Option<String> {
    let attr_name = attr_str(record.get("attributes"), "event.name").filter(|s| !s.is_empty());
    if let Some(name) = &attr_name
        && is_event_identifier(name)
    {
        return Some(name.clone());
    }
    if let Some(name) = record.get("eventName").and_then(Value::as_str)
        && is_event_identifier(name)
    {
        return Some(name.to_owned());
    }
    let body = record
        .get("body")
        .and_then(|b| b.get("stringValue"))
        .and_then(Value::as_str)
        .filter(|b| is_event_identifier(b));
    if let Some(body) = body
        && attr_name.as_deref().is_none_or(|a| body.ends_with(a))
    {
        return Some(body.to_owned());
    }
    attr_name.map(|name| format!("{}{name}", event_prefix(agent)))
}

/// One row to store in `raw_otel_events`.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub event_name: Option<String>,
    pub session_id: Option<String>,
    pub payload: Value,
}

fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Copies `v` without `key` (to rebuild an envelope around a subset).
fn without(v: &Value, key: &str) -> Map<String, Value> {
    let mut map = v.as_object().cloned().unwrap_or_default();
    map.remove(key);
    map
}

/// Splits an `ExportLogsServiceRequest` into one record per log record.
pub fn split_logs(payload: &Value, agent: Agent) -> Vec<Record> {
    let mut out = Vec::new();
    for rl in array(payload, "resourceLogs") {
        let resource_attrs = rl.get("resource").and_then(|r| r.get("attributes"));
        for sl in array(rl, "scopeLogs") {
            for record in array(sl, "logRecords") {
                let mut scope = without(sl, "logRecords");
                scope.insert("logRecords".into(), json!([record]));
                let mut resource = without(rl, "scopeLogs");
                resource.insert("scopeLogs".into(), json!([scope]));
                out.push(Record {
                    event_name: log_event_name(record, agent),
                    session_id: session_id(&[record.get("attributes"), resource_attrs]),
                    payload: json!({ "resourceLogs": [resource] }),
                });
            }
        }
    }
    out
}

/// Data fields a metric may carry its points under.
const METRIC_DATA_KEYS: &[&str] = &[
    "sum",
    "gauge",
    "histogram",
    "exponentialHistogram",
    "summary",
];

/// Splits an `ExportMetricsServiceRequest` into one record per metric and
/// session (a metric's data points can span sessions after `/clear`).
pub fn split_metrics(payload: &Value) -> Vec<Record> {
    let mut out = Vec::new();
    for rm in array(payload, "resourceMetrics") {
        let resource_attrs = rm.get("resource").and_then(|r| r.get("attributes"));
        for sm in array(rm, "scopeMetrics") {
            for metric in array(sm, "metrics") {
                let Some(data_key) = METRIC_DATA_KEYS
                    .iter()
                    .copied()
                    .find(|k| metric.get(*k).is_some())
                else {
                    continue;
                };
                let data = &metric[data_key];
                // Group points by session, keeping first-seen order.
                let mut groups: Vec<(Option<String>, Vec<Value>)> = Vec::new();
                for point in array(data, "dataPoints") {
                    let sid = session_id(&[point.get("attributes"), resource_attrs]);
                    match groups.iter_mut().find(|(s, _)| *s == sid) {
                        Some((_, points)) => points.push(point.clone()),
                        None => groups.push((sid, vec![point.clone()])),
                    }
                }
                for (sid, points) in groups {
                    let mut data = without(data, "dataPoints");
                    data.insert("dataPoints".into(), Value::Array(points));
                    let mut metric_copy = without(metric, data_key);
                    metric_copy.insert(data_key.into(), Value::Object(data));
                    let mut scope = without(sm, "metrics");
                    scope.insert("metrics".into(), json!([metric_copy]));
                    let mut resource = without(rm, "scopeMetrics");
                    resource.insert("scopeMetrics".into(), json!([scope]));
                    out.push(Record {
                        event_name: metric
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        session_id: sid,
                        payload: json!({ "resourceMetrics": [resource] }),
                    });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Receiver
// ---------------------------------------------------------------------------

struct Shared {
    conn: Mutex<Connection>,
    run_id: String,
    agent: Agent,
}

/// A running receiver. Call [`Receiver::stop`] to shut it down.
pub struct Receiver {
    pub addr: SocketAddr,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Receiver {
    /// Binds `127.0.0.1:0` and starts serving in a background task. Events are
    /// stored under `run_id` using a dedicated connection to `db_path`.
    pub async fn start(db_path: &Path, run_id: &str, agent: Agent) -> Result<Self> {
        let conn = db::open(db_path)?;
        let shared = Arc::new(Shared {
            conn: Mutex::new(conn),
            run_id: run_id.to_owned(),
            agent,
        });
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("failed to bind the OTLP receiver")?;
        let addr = listener.local_addr()?;
        let (shutdown, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            axum::serve(listener, router(shared))
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await
        });
        Ok(Self {
            addr,
            shutdown,
            task,
        })
    }

    pub async fn stop(self) -> Result<()> {
        let _ = self.shutdown.send(());
        self.task.await??;
        Ok(())
    }
}

fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/v1/logs", post(logs))
        .route("/v1/metrics", post(metrics))
        .route("/v1/traces", post(traces))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(shared)
}

/// The OTLP/HTTP success response for JSON (an empty Export*ServiceResponse).
fn ok() -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        "{}",
    )
        .into_response()
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    let body = json!({ "code": 3, "message": message.into() }).to_string();
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn logs(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    ingest(s, headers, body, Signal::Logs).await
}

async fn metrics(State(s): State<Arc<Shared>>, headers: HeaderMap, body: Bytes) -> Response {
    ingest(s, headers, body, Signal::Metrics).await
}

/// Traces are accepted so exporters do not report errors, but not stored.
async fn traces() -> Response {
    ok()
}

async fn ingest(shared: Arc<Shared>, headers: HeaderMap, body: Bytes, signal: Signal) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if content_type.contains("protobuf") {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "only OTLP/HTTP JSON is supported",
        );
    }
    let body = match decode_body(&headers, body) {
        Ok(b) => b,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("{e:#}")),
    };
    let payload: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, format!("invalid JSON: {e}")),
    };
    let records = match signal {
        Signal::Logs => split_logs(&payload, shared.agent),
        Signal::Metrics => split_metrics(&payload),
    };
    if records.is_empty() {
        return ok();
    }
    let result = tokio::task::spawn_blocking(move || store(&shared, signal, &records)).await;
    match result {
        Ok(Ok(())) => ok(),
        Ok(Err(e)) => {
            eprintln!("[devmem] failed to store OTLP {signal}: {e:#}");
            error(StatusCode::SERVICE_UNAVAILABLE, "failed to store")
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn decode_body(headers: &HeaderMap, body: Bytes) -> Result<Vec<u8>> {
    let encoding = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("identity");
    match encoding.trim().to_ascii_lowercase().as_str() {
        "" | "identity" => Ok(body.to_vec()),
        "gzip" => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(&body[..])
                .read_to_end(&mut out)
                .context("invalid gzip body")?;
            Ok(out)
        }
        other => anyhow::bail!("unsupported content-encoding {other}"),
    }
}

fn store(shared: &Shared, signal: Signal, records: &[Record]) -> Result<()> {
    let payloads: Vec<String> = records.iter().map(|r| r.payload.to_string()).collect();
    let events: Vec<NewEvent<'_>> = records
        .iter()
        .zip(&payloads)
        .map(|(r, payload)| NewEvent {
            run_id: &shared.run_id,
            agent_session_id: r.session_id.as_deref(),
            agent: shared.agent,
            signal,
            event_name: r.event_name.as_deref(),
            payload_json: payload,
        })
        .collect();
    let mut conn = shared
        .conn
        .lock()
        .map_err(|_| anyhow::anyhow!("db mutex poisoned"))?;
    db::insert_events(&mut conn, &events)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn kv(key: &str, value: &str) -> Value {
        json!({ "key": key, "value": { "stringValue": value } })
    }

    /// A Claude Code style log record.
    pub(crate) fn claude_record(
        name: &str,
        session: &str,
        nanos: i64,
        attrs: &[(&str, &str)],
    ) -> Value {
        let mut list = vec![kv("event.name", name), kv("session.id", session)];
        list.extend(attrs.iter().map(|(k, v)| kv(k, v)));
        json!({
            "timeUnixNano": nanos.to_string(),
            "body": { "stringValue": format!("claude_code.{name}") },
            "attributes": list,
        })
    }

    pub(crate) fn logs_payload(records: Vec<Value>) -> Value {
        json!({
            "resourceLogs": [{
                "resource": { "attributes": [kv("service.name", "claude-code")] },
                "scopeLogs": [{
                    "scope": { "name": "com.anthropic.claude_code.events", "version": "2.0.0" },
                    "logRecords": records,
                }],
            }],
        })
    }

    #[test]
    fn any_value_handles_every_scalar() {
        assert_eq!(
            any_value_string(&json!({"stringValue": "a"})).as_deref(),
            Some("a")
        );
        assert_eq!(
            any_value_string(&json!({"intValue": "42"})).as_deref(),
            Some("42")
        );
        assert_eq!(
            any_value_string(&json!({"intValue": 42})).as_deref(),
            Some("42")
        );
        assert_eq!(
            any_value_string(&json!({"doubleValue": 0.5})).as_deref(),
            Some("0.5")
        );
        assert_eq!(
            any_value_string(&json!({"boolValue": true})).as_deref(),
            Some("true")
        );
        assert_eq!(any_value_string(&json!({})), None);
    }

    #[test]
    fn numeric_and_bool_attrs_parse_from_strings() {
        let attrs = json!([kv("cost_usd", "0.0123"), kv("success", "false"), {"key": "n", "value": {"intValue": "7"}}]);
        assert_eq!(attr_f64(Some(&attrs), "cost_usd"), Some(0.0123));
        assert_eq!(attr_f64(Some(&attrs), "n"), Some(7.0));
        assert_eq!(attr_bool(Some(&attrs), "success"), Some(false));
        assert_eq!(attr_f64(Some(&attrs), "missing"), None);
    }

    #[test]
    fn event_name_resolution() {
        // Claude: short attribute + qualified body.
        let r = claude_record("api_request", "s", 1, &[]);
        assert_eq!(
            log_event_name(&r, Agent::Claude).as_deref(),
            Some("claude_code.api_request")
        );
        // Codex: qualified attribute.
        let r = json!({ "attributes": [kv("event.name", "codex.tool_result")] });
        assert_eq!(
            log_event_name(&r, Agent::Codex).as_deref(),
            Some("codex.tool_result")
        );
        // Short attribute only: prefixed with the agent namespace.
        let r = json!({ "attributes": [kv("event.name", "user_prompt")] });
        assert_eq!(
            log_event_name(&r, Agent::Codex).as_deref(),
            Some("codex.user_prompt")
        );
        // OTLP eventName is used when it is an identifier...
        let r = json!({ "eventName": "x.y", "attributes": [kv("event.name", "z")] });
        assert_eq!(log_event_name(&r, Agent::Claude).as_deref(), Some("x.y"));
        // ...but not when it is a tracing call site (Codex 0.179); the attribute wins.
        let r = json!({
            "eventName": "event otel/src/events/session_telemetry.rs:763",
            "attributes": [kv("event.name", "codex.conversation_starts")],
        });
        assert_eq!(
            log_event_name(&r, Agent::Codex).as_deref(),
            Some("codex.conversation_starts")
        );
        let r = json!({ "eventName": "event otel/src/metrics/client.rs:344" });
        assert_eq!(log_event_name(&r, Agent::Codex), None);
        // Free-text body is not an event name.
        let r = json!({ "body": { "stringValue": "request failed. retrying" } });
        assert_eq!(log_event_name(&r, Agent::Claude), None);
    }

    #[test]
    fn split_logs_keeps_envelope_per_record() {
        let payload = logs_payload(vec![
            claude_record("user_prompt", "s1", 1, &[]),
            claude_record("api_request", "s1", 2, &[("cost_usd", "0.01")]),
        ]);
        let records = split_logs(&payload, Agent::Claude);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].event_name.as_deref(),
            Some("claude_code.user_prompt")
        );
        assert_eq!(records[1].session_id.as_deref(), Some("s1"));

        let rl = &records[1].payload["resourceLogs"][0];
        assert_eq!(rl["resource"]["attributes"][0]["key"], "service.name");
        let sl = &rl["scopeLogs"][0];
        assert_eq!(sl["scope"]["name"], "com.anthropic.claude_code.events");
        assert_eq!(sl["logRecords"].as_array().unwrap().len(), 1);
        assert_eq!(sl["logRecords"][0]["timeUnixNano"], "2");
    }

    #[test]
    fn session_id_falls_back_to_resource_and_codex_keys() {
        let payload = json!({
            "resourceLogs": [{
                "resource": { "attributes": [kv("conversation.id", "c1")] },
                "scopeLogs": [{ "logRecords": [{ "attributes": [kv("event.name", "codex.user_prompt")] }] }],
            }],
        });
        let records = split_logs(&payload, Agent::Codex);
        assert_eq!(records[0].session_id.as_deref(), Some("c1"));
    }

    #[test]
    fn split_metrics_groups_points_by_session() {
        let point = |sid: &str, v: f64| json!({ "attributes": [kv("session.id", sid)], "asDouble": v, "startTimeUnixNano": "1", "timeUnixNano": "2" });
        let payload = json!({
            "resourceMetrics": [{
                "resource": { "attributes": [] },
                "scopeMetrics": [{
                    "scope": { "name": "claude" },
                    "metrics": [
                        { "name": "claude_code.cost.usage", "unit": "USD",
                          "sum": { "aggregationTemporality": 1, "isMonotonic": true,
                                   "dataPoints": [point("a", 0.1), point("b", 0.2), point("a", 0.3)] } },
                        { "name": "claude_code.session.count",
                          "sum": { "aggregationTemporality": 1, "dataPoints": [point("a", 1.0)] } },
                    ],
                }],
            }],
        });
        let records = split_metrics(&payload);
        assert_eq!(records.len(), 3);
        assert_eq!(
            records[0].event_name.as_deref(),
            Some("claude_code.cost.usage")
        );
        assert_eq!(records[0].session_id.as_deref(), Some("a"));
        let m = &records[0].payload["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0];
        assert_eq!(m["unit"], "USD");
        assert_eq!(m["sum"]["aggregationTemporality"], 1);
        assert_eq!(m["sum"]["dataPoints"].as_array().unwrap().len(), 2);
        assert_eq!(records[1].session_id.as_deref(), Some("b"));
        assert_eq!(
            records[2].event_name.as_deref(),
            Some("claude_code.session.count")
        );
    }

    fn test_shared() -> (tempfile::TempDir, Arc<Shared>) {
        let (dir, conn) = db::tests::temp_db();
        db::insert_run(&conn, &db::tests::sample_run("r1")).unwrap();
        let shared = Arc::new(Shared {
            conn: Mutex::new(conn),
            run_id: "r1".into(),
            agent: Agent::Claude,
        });
        (dir, shared)
    }

    fn stored(shared: &Shared) -> Vec<db::RawEvent> {
        db::events_for_runs(&shared.conn.lock().unwrap(), &["r1"]).unwrap()
    }

    async fn post_json(
        app: Router,
        path: &str,
        body: Vec<u8>,
        extra: &[(&str, &str)],
    ) -> StatusCode {
        let mut req = Request::post(path).header("content-type", "application/json");
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        app.oneshot(req.body(Body::from(body)).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn receiver_stores_logs_and_metrics_but_not_traces() {
        let (_dir, shared) = test_shared();
        let app = router(shared.clone());

        let logs = logs_payload(vec![claude_record("user_prompt", "s1", 1, &[])]);
        assert_eq!(
            post_json(app.clone(), "/v1/logs", logs.to_string().into_bytes(), &[]).await,
            StatusCode::OK
        );

        let metrics = json!({ "resourceMetrics": [{ "scopeMetrics": [{ "metrics": [
            { "name": "claude_code.token.usage", "sum": { "aggregationTemporality": 1, "dataPoints": [{ "asInt": "5" }] } }
        ] }] }] });
        assert_eq!(
            post_json(
                app.clone(),
                "/v1/metrics",
                metrics.to_string().into_bytes(),
                &[]
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(
            post_json(app.clone(), "/v1/traces", b"{}".to_vec(), &[]).await,
            StatusCode::OK
        );

        let events = stored(&shared);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].signal, Signal::Logs);
        assert_eq!(
            events[0].event_name.as_deref(),
            Some("claude_code.user_prompt")
        );
        assert_eq!(events[0].agent_session_id.as_deref(), Some("s1"));
        assert_eq!(events[1].signal, Signal::Metrics);
        assert_eq!(
            events[1].event_name.as_deref(),
            Some("claude_code.token.usage")
        );
    }

    #[tokio::test]
    async fn receiver_accepts_gzip_and_rejects_bad_input() {
        use std::io::Write;
        let (_dir, shared) = test_shared();
        let app = router(shared.clone());

        let logs = logs_payload(vec![claude_record("user_prompt", "s1", 1, &[])]);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(logs.to_string().as_bytes()).unwrap();
        let body = gz.finish().unwrap();
        assert_eq!(
            post_json(
                app.clone(),
                "/v1/logs",
                body,
                &[("content-encoding", "gzip")]
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(stored(&shared).len(), 1);

        assert_eq!(
            post_json(app.clone(), "/v1/logs", b"not json".to_vec(), &[]).await,
            StatusCode::BAD_REQUEST
        );
        let req = Request::post("/v1/logs")
            .header("content-type", "application/x-protobuf")
            .body(Body::from(vec![0u8; 4]))
            .unwrap();
        assert_eq!(
            app.oneshot(req).await.unwrap().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
        assert_eq!(stored(&shared).len(), 1);
    }

    #[tokio::test]
    async fn receiver_binds_a_free_port_and_stops() {
        let (dir, conn) = db::tests::temp_db();
        db::insert_run(&conn, &db::tests::sample_run("r1")).unwrap();
        let path = dir.path().join("nested/memory.db");
        let a = Receiver::start(&path, "r1", Agent::Claude).await.unwrap();
        let b = Receiver::start(&path, "r1", Agent::Claude).await.unwrap();
        assert_ne!(a.addr.port(), b.addr.port());
        assert!(a.addr.ip().is_loopback());
        a.stop().await.unwrap();
        b.stop().await.unwrap();
    }
}
