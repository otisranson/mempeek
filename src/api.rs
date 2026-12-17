//! HTTP routes.

use std::convert::Infallible;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::stream::{self, Stream};
use serde::Deserialize;

use crate::procfs::{ProcFs, ProcessInfo, Snapshot};

const INDEX_HTML: &str = include_str!("../static/index.html");

/// Smallest and largest refresh interval a client may ask for.
pub const MIN_INTERVAL: Duration = Duration::from_millis(100);
pub const MAX_INTERVAL: Duration = Duration::from_secs(10);

/// Shared server state.
#[derive(Debug, Clone)]
pub struct AppState {
    pub procfs: ProcFs,
    /// Refresh interval used when a stream client does not ask for one.
    pub default_interval: Duration,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            procfs: ProcFs::default(),
            default_interval: Duration::from_millis(500),
        }
    }
}

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/processes", get(list_processes))
        .route("/api/processes/{pid}", get(get_snapshot))
        .route("/api/processes/{pid}/stream", get(stream_snapshots))
        .with_state(Arc::new(state))
}

async fn index() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-cache")], Html(INDEX_HTML))
}

/// An IO error from `/proc`, mapped onto an HTTP status.
pub struct ApiError(io::Error);

impl From<io::Error> for ApiError {
    fn from(e: io::Error) -> Self {
        Self(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match self.0.kind() {
            io::ErrorKind::NotFound => (StatusCode::NOT_FOUND, "no such process".to_owned()),
            io::ErrorKind::PermissionDenied => (
                StatusCode::FORBIDDEN,
                "permission denied: run memscope as the process owner or as root".to_owned(),
            ),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, self.0.to_string()),
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)))
}

async fn list_processes(
    State(state): State<Arc<AppState>>,
) -> Result<Json<Vec<ProcessInfo>>, ApiError> {
    let procfs = state.procfs.clone();
    Ok(Json(blocking(move || procfs.processes()).await?))
}

async fn get_snapshot(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<u32>,
) -> Result<Json<Snapshot>, ApiError> {
    let procfs = state.procfs.clone();
    Ok(Json(blocking(move || procfs.snapshot(pid)).await?))
}

#[derive(Debug, Deserialize)]
struct StreamParams {
    interval_ms: Option<u64>,
}

/// Streams a `snapshot` event every interval until the process exits, then
/// sends one `exit` event and closes. Fails up front if the process cannot be
/// read, so clients get a proper status code instead of an empty stream.
async fn stream_snapshots(
    State(state): State<Arc<AppState>>,
    Path(pid): Path<u32>,
    Query(params): Query<StreamParams>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let interval = params
        .interval_ms
        .map(Duration::from_millis)
        .unwrap_or(state.default_interval)
        .clamp(MIN_INTERVAL, MAX_INTERVAL);

    let procfs = state.procfs.clone();
    let first = {
        let procfs = procfs.clone();
        blocking(move || procfs.snapshot(pid)).await?
    };

    struct Tick {
        procfs: ProcFs,
        next: Option<Snapshot>,
        ticker: tokio::time::Interval,
        done: bool,
    }
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let init = Tick {
        procfs,
        next: Some(first),
        ticker,
        done: false,
    };

    let stream = stream::unfold(init, move |mut st| async move {
        if st.done {
            return None;
        }
        st.ticker.tick().await;
        let snapshot = match st.next.take() {
            Some(s) => Ok(s),
            None => {
                let procfs = st.procfs.clone();
                blocking(move || procfs.snapshot(pid)).await
            }
        };
        let event = match snapshot {
            Ok(s) => Event::default()
                .event("snapshot")
                .json_data(&s)
                .unwrap_or_default(),
            Err(e) => {
                st.done = true;
                Event::default().event("exit").data(e.to_string())
            }
        };
        Some((Ok(event), st))
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
