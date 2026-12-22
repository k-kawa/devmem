//! `devmem stats`: local dashboard (the embedded web/ build) and its JSON API.
//!
//! Every request opens its own connection and recomputes from the raw rows
//! (ELT); there is no cache or aggregate table.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Local, NaiveDate, TimeZone, Utc};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::analytics::{self, Dataset, Granularity, GroupBy, Window};
use crate::db::{self, Category, Mode};

/// Built from web/ by build.rs (React + TypeScript, bundled into one file).
const DASHBOARD: &str = include_str!(concat!(env!("OUT_DIR"), "/web/index.html"));
const DEFAULT_DAYS: i64 = 30;

struct AppState {
    db_path: PathBuf,
    home: Option<PathBuf>,
    port: u16,
}

pub fn serve(port: u16, open_browser: bool) -> Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let db_path = db::default_path()?;
            // Create/migrate up front so errors surface before serving.
            drop(db::open(&db_path)?);
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("cannot listen on {addr} (try --port)"))?;
            let port = listener.local_addr()?.port();
            let state = Arc::new(AppState {
                db_path,
                home: std::env::var_os("HOME").map(PathBuf::from),
                port,
            });
            let url = format!("http://127.0.0.1:{port}/");
            eprintln!("[devmem] dashboard: {url} (Ctrl-C to stop)");
            if open_browser && let Err(e) = open::that(&url) {
                eprintln!("[devmem] could not open a browser: {e}");
            }
            axum::serve(listener, router(state))
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await?;
            Ok(())
        })
}

fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/api/projects", get(projects))
        .route("/api/summary", get(summary))
        .route("/api/timeseries", get(timeseries))
        .route("/api/struggles", get(struggles))
        .route("/api/runs", get(runs))
        .route("/api/runs/{id}", axum::routing::patch(patch_run))
        .route("/api/runs/{id}/timeline", get(timeline))
        .route("/api/context-health", get(context_health))
        .route("/api/models", get(models))
        .route("/api/tools", get(tools))
        .route("/api/before-after", get(before_after))
        .route(
            "/api/annotations",
            get(list_annotations).post(create_annotation),
        )
        .route("/api/annotations/{id}", delete(delete_annotation))
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .with_state(state)
}

/// Rejects requests whose Host is not this loopback server, which blocks DNS
/// rebinding from web pages. (Writes need a JSON body or a non-simple method,
/// so cross-site forms are already stopped by CORS preflight.)
async fn check_host(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let allowed = [
        format!("127.0.0.1:{}", s.port),
        format!("localhost:{}", s.port),
        format!("[::1]:{}", s.port),
    ];
    if allowed.iter().any(|a| a == host) {
        next.run(req).await
    } else {
        ApiError(StatusCode::FORBIDDEN, "unexpected Host header".into()).into_response()
    }
}

// ---------------------------------------------------------------------------
// Plumbing
// ---------------------------------------------------------------------------

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

fn bad_request(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

type ApiResult = Result<Json<Value>, ApiError>;

/// Runs blocking DB work off the async runtime.
async fn with_db<T: Send + 'static>(
    s: &AppState,
    f: impl FnOnce(&Connection) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let path = s.db_path.clone();
    tokio::task::spawn_blocking(move || {
        let conn = db::open(&path)?;
        f(&conn)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

fn to_json(v: impl serde::Serialize) -> ApiResult {
    serde_json::to_value(v)
        .map(Json)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, Default, Deserialize)]
struct RangeQuery {
    from: Option<String>,
    to: Option<String>,
    project: Option<String>,
    group_by: Option<GroupBy>,
    granularity: Option<Granularity>,
    window: Option<String>,
}

/// Accepts `YYYY-MM-DD` (local day; `to` is inclusive) or RFC 3339.
fn parse_time(s: &str, end_of_day: bool) -> Result<DateTime<Utc>, ApiError> {
    if let Ok(t) = DateTime::parse_from_rfc3339(s) {
        return Ok(t.with_timezone(&Utc));
    }
    let d = NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .map_err(|_| bad_request(format!("invalid date {s:?} (use YYYY-MM-DD)")))?;
    let d = if end_of_day { d + Duration::days(1) } else { d };
    let local = d.and_hms_opt(0, 0, 0).expect("midnight exists");
    Local
        .from_local_datetime(&local)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .ok_or_else(|| bad_request(format!("invalid local date {s:?}")))
}

impl RangeQuery {
    fn range(&self) -> Result<(DateTime<Utc>, DateTime<Utc>), ApiError> {
        let to = match &self.to {
            Some(s) => parse_time(s, true)?,
            None => Utc::now(),
        };
        let from = match &self.from {
            Some(s) => parse_time(s, false)?,
            None => to - Duration::days(DEFAULT_DAYS),
        };
        if from >= to {
            return Err(bad_request("`from` must be before `to`"));
        }
        Ok((from, to))
    }

    fn project(&self) -> Option<String> {
        self.project.clone().filter(|p| !p.is_empty())
    }

    fn window(&self) -> Result<Window, ApiError> {
        let Some(w) = self.window.as_deref() else {
            return Ok(Window::Days(7));
        };
        let (kind, n) = w
            .split_once(':')
            .ok_or_else(|| bad_request("window must be days:N or sessions:N"))?;
        let n: usize = n
            .parse()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| bad_request("window size must be a positive integer"))?;
        match kind {
            "days" => Ok(Window::Days(n as i64)),
            "sessions" => Ok(Window::Sessions(n)),
            _ => Err(bad_request("window must be days:N or sessions:N")),
        }
    }

    async fn dataset(&self, s: &AppState) -> Result<Dataset, ApiError> {
        let (from, to) = self.range()?;
        let project = self.project();
        with_db(s, move |conn| {
            Ok(Dataset::load(conn, from, to, project.as_deref())?)
        })
        .await
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn index() -> Html<&'static str> {
    Html(DASHBOARD)
}

async fn summary(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    let projects = with_db(&s, |conn| Ok(db::list_projects(conn)?)).await?;
    to_json(json!({
        "from": ds.from,
        "to": ds.to,
        "totals": analytics::summary(&ds),
        "groups": analytics::grouped(&ds, q.group_by.unwrap_or(GroupBy::Agent)),
        "projects": projects,
    }))
}

async fn projects(State(s): State<Arc<AppState>>) -> ApiResult {
    to_json(with_db(&s, |conn| Ok(db::list_projects(conn)?)).await?)
}

async fn timeseries(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    let group_by = match q.group_by.unwrap_or(GroupBy::None) {
        g @ (GroupBy::None | GroupBy::Agent | GroupBy::Mode) => g,
        _ => return Err(bad_request("group_by must be agent, mode or none")),
    };
    let annotations: Vec<_> = ds
        .annotations
        .iter()
        .filter(|a| a.created_at >= ds.from && a.created_at < ds.to)
        .collect();
    to_json(json!({
        "points": analytics::timeseries(&ds, q.granularity.unwrap_or(Granularity::Day), group_by),
        "annotations": annotations,
        "boundaries": analytics::boundaries(&ds),
    }))
}

async fn struggles(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    to_json(analytics::struggles(&ds))
}

async fn runs(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    let mut out: Vec<Value> = ds
        .runs_in_range()
        .map(|run| {
            let sessions: Vec<_> = ds.sessions.iter().filter(|s| s.run_id == run.id).collect();
            json!({
                "run": run,
                "kpis": analytics::Kpis::compute([run], sessions.iter().copied()),
                "sessions": sessions,
            })
        })
        .collect();
    out.reverse(); // newest first
    to_json(out)
}

async fn timeline(State(s): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> ApiResult {
    let detail = with_db(&s, move |conn| Ok(analytics::run_detail(conn, &id)?)).await?;
    let Some(detail) = detail else {
        return Err(ApiError(StatusCode::NOT_FOUND, "run not found".into()));
    };
    let sessions: Vec<Value> = detail
        .sessions
        .iter()
        .map(|s| json!({ "session": s, "turns": s.turns }))
        .collect();
    to_json(json!({
        "run": detail.run,
        "kpis": analytics::Kpis::compute([&detail.run], &detail.sessions),
        "sessions": sessions,
    }))
}

#[derive(Debug, Deserialize)]
struct PatchRun {
    mode: Option<Mode>,
    /// Absent: unchanged; null or "": cleared.
    #[serde(default, deserialize_with = "double_option")]
    title: Option<Option<String>>,
}

fn double_option<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

async fn patch_run(
    State(s): State<Arc<AppState>>,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<PatchRun>,
) -> ApiResult {
    let title = body
        .title
        .map(|t| t.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()));
    let run = with_db(&s, move |conn| {
        if !db::update_run(conn, &id, body.mode, title.as_ref().map(|t| t.as_deref()))? {
            return Err(ApiError(StatusCode::NOT_FOUND, "run not found".into()));
        }
        Ok(db::get_run(conn, &id)?)
    })
    .await?;
    to_json(run)
}

async fn context_health(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    let bands = analytics::turn_bands(&ds);
    to_json(json!({
        "cache": analytics::cache_series(&ds, q.granularity.unwrap_or(Granularity::Day)),
        "clear_hint": analytics::clear_hint(&bands),
        "bands": bands,
        "plan_vs_edit": analytics::plan_vs_edit(&ds),
    }))
}

async fn models(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    to_json(analytics::models(&ds))
}

async fn tools(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let ds = q.dataset(&s).await?;
    let extensions = s
        .home
        .as_deref()
        .map(|h| analytics::extensions(&ds, h))
        .unwrap_or_default();
    to_json(json!({
        "tools": analytics::tools(&ds),
        "extensions": extensions,
    }))
}

async fn before_after(State(s): State<Arc<AppState>>, Query(q): Query<RangeQuery>) -> ApiResult {
    let window = q.window()?;
    let ds = q.dataset(&s).await?;
    let rows: Vec<_> = analytics::boundaries(&ds)
        .iter()
        .map(|b| analytics::before_after(&ds, b, window))
        .collect();
    to_json(rows)
}

async fn list_annotations(
    State(s): State<Arc<AppState>>,
    Query(q): Query<RangeQuery>,
) -> ApiResult {
    let (from, to) = q.range()?;
    let project = q.project();
    let rows = with_db(&s, move |conn| {
        Ok(db::list_annotations(conn, from, to, project.as_deref())?)
    })
    .await?;
    to_json(rows)
}

#[derive(Debug, Deserialize)]
struct NewAnnotation {
    note: String,
    project: Option<String>,
    category: Option<Category>,
}

async fn create_annotation(
    State(s): State<Arc<AppState>>,
    Json(body): Json<NewAnnotation>,
) -> Result<impl IntoResponse, ApiError> {
    let note = body.note.trim().to_owned();
    if note.is_empty() {
        return Err(bad_request("note must not be empty"));
    }
    let project = body.project.filter(|p| !p.trim().is_empty());
    let category = body.category.unwrap_or(Category::Workflow);
    let id = with_db(&s, move |conn| {
        Ok(db::insert_annotation(
            conn,
            project.as_deref(),
            category,
            &note,
        )?)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

async fn delete_annotation(
    State(s): State<Arc<AppState>>,
    UrlPath(id): UrlPath<i64>,
) -> Result<StatusCode, ApiError> {
    let deleted = with_db(&s, move |conn| Ok(db::delete_annotation(conn, id)?)).await?;
    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(
            StatusCode::NOT_FOUND,
            "annotation not found".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::tests::{SEC, api, prompt, store_logs, tool};
    use crate::db::Agent;
    use crate::db::tests::{sample_run, temp_db};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    const PORT: u16 = 8787;

    fn app() -> (tempfile::TempDir, Router) {
        let (dir, mut conn) = temp_db();
        db::insert_run(&conn, &sample_run("r1")).unwrap();
        let t = (Utc::now().timestamp() - 600) * SEC;
        store_logs(
            &mut conn,
            "r1",
            Agent::Claude,
            vec![
                prompt("s", t),
                api("s", t + SEC, "0.10", "100", "300"),
                tool("s", t + 2 * SEC, "Bash", false),
            ],
        );
        let state = Arc::new(AppState {
            db_path: dir.path().join("nested/memory.db"),
            home: None,
            port: PORT,
        });
        (dir, router(state))
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", format!("127.0.0.1:{PORT}"));
        let body = match body {
            Some(b) => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
            None => Body::empty(),
        };
        let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    #[tokio::test]
    async fn serves_dashboard_and_rejects_foreign_hosts() {
        let (_dir, app) = app();
        let req = Request::get("/")
            .header("host", format!("localhost:{PORT}"))
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let req = Request::get("/api/summary")
            .header("host", "evil.example:8787")
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            app.oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn read_endpoints_return_aggregates() {
        let (_dir, app) = app();
        let (st, v) = call(&app, "GET", "/api/summary?group_by=rules_hash", None).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["totals"]["sessions"], 1);
        assert_eq!(v["groups"][0]["key"], "9f3a1c000000");
        assert_eq!(v["projects"][0], "devmem");
        let (_, v) = call(&app, "GET", "/api/projects", None).await;
        assert_eq!(v, json!(["devmem"]));

        let (st, v) = call(
            &app,
            "GET",
            "/api/timeseries?granularity=week&group_by=agent",
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["points"][0]["group"], "claude");

        let (st, _) = call(&app, "GET", "/api/timeseries?group_by=project", None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (_, v) = call(&app, "GET", "/api/runs", None).await;
        assert_eq!(v[0]["run"]["id"], "r1");
        assert_eq!(v[0]["sessions"][0]["kpi"]["turns"], 1);

        let (st, v) = call(&app, "GET", "/api/runs/r1/timeline", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["sessions"][0]["turns"][0]["tools"][0]["name"], "Bash");
        let (st, _) = call(&app, "GET", "/api/runs/nope/timeline", None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (_, v) = call(&app, "GET", "/api/context-health", None).await;
        assert_eq!(v["bands"][0]["turns"], 1);
        let (_, v) = call(&app, "GET", "/api/models", None).await;
        assert_eq!(v[0]["model"], "claude-opus-5-5");
        let (_, v) = call(&app, "GET", "/api/tools", None).await;
        assert_eq!(v["tools"][0]["errors"], 1);
        let (st, v) = call(&app, "GET", "/api/struggles", None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v.as_array().unwrap().len(), 0);
        let (st, _) = call(&app, "GET", "/api/before-after?window=sessions:5", None).await;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call(&app, "GET", "/api/before-after?window=weeks:1", None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = call(&app, "GET", "/api/summary?from=2026-13-01", None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn patch_run_and_annotation_crud() {
        let (_dir, app) = app();
        let (st, v) = call(
            &app,
            "PATCH",
            "/api/runs/r1",
            Some(json!({ "mode": "review", "title": "OAuth" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(
            (v["mode"].as_str(), v["title"].as_str()),
            (Some("review"), Some("OAuth"))
        );
        let (_, v) = call(
            &app,
            "PATCH",
            "/api/runs/r1",
            Some(json!({ "title": null })),
        )
        .await;
        assert_eq!(
            (v["mode"].as_str(), v["title"].is_null()),
            (Some("review"), true)
        );
        let (st, _) = call(
            &app,
            "PATCH",
            "/api/runs/r1",
            Some(json!({ "mode": "nap" })),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        let (st, _) = call(
            &app,
            "PATCH",
            "/api/runs/zzz",
            Some(json!({ "mode": "plan" })),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        let (st, v) = call(
            &app,
            "POST",
            "/api/annotations",
            Some(json!({ "note": "add MCP", "category": "tool" })),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let id = v["id"].as_i64().unwrap();
        let (_, v) = call(&app, "GET", "/api/annotations", None).await;
        assert_eq!(v[0]["note"], "add MCP");
        assert!(v[0]["project"].is_null());
        let (st, _) = call(
            &app,
            "POST",
            "/api/annotations",
            Some(json!({ "note": "  " })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = call(&app, "DELETE", &format!("/api/annotations/{id}"), None).await;
        assert_eq!(st, StatusCode::NO_CONTENT);
        let (st, _) = call(&app, "DELETE", &format!("/api/annotations/{id}"), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
}
