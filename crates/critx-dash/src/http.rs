//! No mutating or arbitrary-resource route is registered here.
use super::{CellId, RecordKey, RunId, SnapshotId};
use super::{Observe, Page, ReadError, ReadResult};
use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{MethodRouter, get},
};
use serde_json::json;
use std::{
    fmt, io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};
use tokio::net::TcpListener;
type Observer = Arc<dyn Observe>;
/// One route the dashboard serves, with its method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
}
/// Every route the dashboard serves. The router is built from this table alone and registers
/// each entry as a read: no route writes, answers, retries or dismisses anything.
pub const ROUTES: &[Route] = &[
    Route {
        method: "GET",
        path: "/",
    },
    Route {
        method: "GET",
        path: "/assets/main.mjs",
    },
    Route {
        method: "GET",
        path: "/assets/style.css",
    },
    Route {
        method: "GET",
        path: "/api/current",
    },
    Route {
        method: "GET",
        path: "/api/runs/{id}",
    },
    Route {
        method: "GET",
        path: "/api/history/{at}/{cell}",
    },
    Route {
        method: "GET",
        path: "/api/records/{at}/{key}",
    },
];
fn read_route(path: &str) -> MethodRouter<Observer> {
    match path {
        "/" => get(|| async { Html(include_str!("../assets/index.html")) }),
        "/assets/main.mjs" => get(|| async {
            (
                [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                include_str!("../assets/main.mjs"),
            )
        }),
        "/assets/style.css" => get(|| async {
            (
                [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                include_str!("../assets/style.css"),
            )
        }),
        "/api/current" => get(current),
        "/api/runs/{id}" => get(run),
        "/api/history/{at}/{cell}" => get(history),
        "/api/records/{at}/{key}" => get(record),
        _ => MethodRouter::new(),
    }
}
/// Binding is separate from serving so the host can print/open the assigned URL.
pub struct Dashboard {
    listener: TcpListener,
    addr: SocketAddr,
    app: Router,
}
impl fmt::Debug for Dashboard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dashboard")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}
impl Dashboard {
    pub async fn bind(observer: Observer) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let mut app = Router::new();
        for r in ROUTES {
            app = app.route(r.path, read_route(r.path));
        }
        let app = app
            .with_state(observer)
            .layer(middleware::from_fn_with_state(addr.to_string(), boundary));
        Ok(Self {
            listener,
            addr,
            app,
        })
    }
    pub fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }
    pub async fn serve(self) -> io::Result<()> {
        axum::serve(self.listener, self.app).await
    }
}
async fn boundary(State(host): State<String>, r: Request<Body>, next: Next) -> Response {
    let h = r.headers();
    if h.get_all(header::HOST).iter().count() != 1
        || h.get(header::HOST).and_then(|v| v.to_str().ok()) != Some(host.as_str())
        || h.get_all(header::ORIGIN)
            .iter()
            .any(|o| o.as_bytes() != format!("http://{host}").as_bytes())
        || h.get("sec-fetch-site")
            .is_some_and(|s| s != "same-origin" && s != "none")
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut resp = next.run(r).await;
    let h = resp.headers_mut();
    for (k, v) in [
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
        ("cross-origin-resource-policy", "same-origin"),
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    resp
}
async fn read<T: serde::Serialize + Send + 'static>(
    f: impl FnOnce() -> ReadResult<T> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(f)
        .await
        .unwrap_or(Err(ReadError::Unavailable))
    {
        Ok(x) => Json(x).into_response(),
        Err(e) => (
            match e {
                ReadError::Expired => StatusCode::GONE,
                ReadError::NotListed => StatusCode::NOT_FOUND,
                _ => StatusCode::SERVICE_UNAVAILABLE,
            },
            Json(json!({"reason":e.message()})),
        )
            .into_response(),
    }
}
async fn current(State(o): State<Observer>, Query(p): Query<Page>) -> Response {
    read(move || o.snapshot(None, p)).await
}
async fn run(State(o): State<Observer>, Path(id): Path<RunId>, Query(p): Query<Page>) -> Response {
    read(move || o.snapshot(Some(&id), p)).await
}
async fn history(
    State(o): State<Observer>,
    Path((at, c)): Path<(SnapshotId, CellId)>,
    Query(p): Query<Page>,
) -> Response {
    read(move || o.history(&at, &c, p)).await
}
async fn record(
    State(o): State<Observer>,
    Path((at, k)): Path<(SnapshotId, RecordKey)>,
) -> Response {
    read(move || o.record(&at, &k)).await
}
