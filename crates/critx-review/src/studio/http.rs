// SPDX-License-Identifier: Apache-2.0
use super::*;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, RawQuery, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
fn document_key(query: &str, prefix: &str) -> Result<Key> {
    let bad = || invalid("Supply one URL-encoded review path");
    let value = query
        .strip_prefix(prefix)
        .filter(|v| !v.contains('&'))
        .ok_or_else(bad)?;
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        decoded.push(match b {
            b'+' => b' ',
            b'%' => {
                let mut digit = || {
                    bytes
                        .next()
                        .and_then(|b| char::from(b).to_digit(16))
                        .ok_or_else(bad)
                };
                u8::try_from(digit()? * 16 + digit()?).map_err(error)?
            }
            _ => b,
        });
    }
    Key::parse(std::str::from_utf8(&decoded).map_err(error)?).map_err(error)
}

async fn state(State(app): State<Arc<App>>, RawQuery(query): RawQuery) -> Response {
    response(move || {
        let key = query
            .as_deref()
            .map(|q| document_key(q, "doc="))
            .transpose()?;
        app.view(&*app.lock()?, key.as_ref())
    })
    .await
}

async fn document(State(app): State<Arc<App>>, RawQuery(query): RawQuery) -> Response {
    response(move || {
        let key = document_key(query.as_deref().unwrap_or_default(), "path=")?;
        let s = app.lock()?;
        let revision = s.store.revision().map_err(error)?;
        if s.index.borrow().revision != Some(revision) {
            app.view(&s, Some(&key))?;
        }
        let index = s.index.borrow();
        let file = index
            .files
            .get(&key)
            .ok_or_else(|| invalid("Choose a document in this review"))?;
        let bytes = s.store.original(&file.subject.original).map_err(error)?;
        let old = file
            .previous()
            .map(|b| s.store.original(b))
            .transpose()
            .map_err(error)?;
        let mut row = file.summary(&bytes);
        file.populate(
            &mut row,
            &Draft::file(&key, &bytes)?,
            &bytes,
            old.as_deref(),
        );
        s.enrich(&mut row, file, &bytes, &index.files);
        row.as_object_mut()
            .ok_or_else(|| invalid("Missing document summary"))?
            .insert("revision".into(), json!(revision));
        Ok(row)
    })
    .await
}

async fn response(f: impl FnOnce() -> Result<Value> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(view)) => Json(view).into_response(),
        Ok(Err(e)) => (
            if matches!(
                e.code,
                "review_revision" | "review_selection" | "proposal_conflict" | "already_applied" | "decision_replaced" | "revert_changed" | "file_changed"
            ) {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            },
            Json(json!({"code":e.code,"error":e.message})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"code":"session_worker","error":"The review worker stopped. Reopen the studio to recover the session."})),
        )
            .into_response(),
    }
}
fn assets() -> Router<Arc<App>> {
    let javascript = |source: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, "text/javascript")], source) })
    };
    Router::new()
        .route("/appearance.js", javascript(include_str!("appearance.js")))
        .route("/studio.js", javascript(include_str!("studio.js")))
        .route("/inspector.js", javascript(include_str!("inspector.js")))
        .route("/argument.js", javascript(include_str!("argument.js")))
        .route(
            "/diagram.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    format!(
                        "{}\n{}",
                        regen_render::viewport::COMPONENT_JS,
                        regen_render::diagram::COMPONENT_JS
                    ),
                )
            }),
        )
        .route(
            "/diagram.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    format!(
                        "{}\n{}",
                        regen_render::viewport::COMPONENT_CSS,
                        regen_render::diagram::COMPONENT_CSS
                    ),
                )
            }),
        )
}

pub(super) fn router(app: Arc<App>, address: SocketAddr) -> Result<(Router, String)> {
    let secret = || -> Result<String> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)
            .map_err(|_| invalid("Studio session randomness unavailable"))?;
        Ok(critx_wire::sha256_hex(&bytes).to_string())
    };
    let token = secret()?;
    let launch = Arc::new(Mutex::new(Some(token.clone())));
    let cookie = format!("studio_{}={}", address.port(), secret()?);
    let set_cookie = format!("{cookie}; HttpOnly; SameSite=Strict; Path=/api/");
    let context = match app.theme {
        crate::artifact_style::ArtifactTheme::Hephaestus => "hephaestus",
        crate::artifact_style::ArtifactTheme::Ares => "ares",
    };
    let router = Router::new()
        .route("/session", post(move |Json(offered): Json<String>| async move {
            let Ok(mut token) = launch.lock() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
            if token.as_ref() != Some(&offered) {
                return (StatusCode::FORBIDDEN, Json(json!({"code":"launch_refused","error":"This studio address is no longer available."}))).into_response();
            }
            token.take();
            ([(header::SET_COOKIE, set_cookie)], Json(true)).into_response()
        }))
        .route("/", get(move || async move { Html(templates::STUDIO_HTML
            .replace("<html lang=\"en\">", &format!("<html lang=\"en\" data-context=\"{context}\">"))
            .replace("<script src=\"/studio.js\"", "<script src=\"/inspector.js\" defer></script><script src=\"/studio.js\"")
            .replace("<link rel=\"stylesheet\"", "<script src=\"/appearance.js\"></script><link rel=\"stylesheet\"")) }))
        .route(
            "/studio.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    format!("{}\n{}", templates::STUDIO_CSS, include_str!("studio.css")),
                )
            }),
        )
        .route(
            "/fonts/{name}",
            get(
                |axum::extract::Path(name): axum::extract::Path<String>| async move {
                    let machine_type = regen_render::fonts::files();
                    match templates::STUDIO_FONTS.iter().chain(machine_type.iter()).find(|(n, _)| *n == name) {
                        Some((n, b)) => (
                            [(
                                header::CONTENT_TYPE,
                                if n.ends_with(".woff2") {
                                    "font/woff2"
                                } else {
                                    "text/plain"
                                },
                            )],
                            *b,
                        )
                            .into_response(),
                        None => StatusCode::NOT_FOUND.into_response(),
                    }
                },
            ),
        )
        .merge(assets())
        .route("/api/state", get(state))
        .route("/api/document", get(document))
        .route(
            "/api/action",
            post(
                |State(app): State<Arc<App>>, body: axum::body::Bytes| async move {
                    response(move || {
                        let v = critx_wire::parse_bounded_json(&body, Limits::default().json)
                            .map_err(|_|StudioError::invalid("action_json","The request was not valid review JSON. Reload the studio and try the action again."))?;
                        app.apply(actions::Request::decode(v).map_err(|_format|StudioError::invalid("action_format","This action is not available for the current studio. Reload and choose an available control."))?)
                    })
                    .await
                },
            ),
        );
    let host = address.to_string();
    let origin = format!("http://{host}");
    let router = router.with_state(app).layer(DefaultBodyLimit::max(8<<20)).layer(middleware::from_fn(move|req:Request,next:Next|{
        let h=req.headers();let matches=|name:header::HeaderName,value:&str,optional| {let mut values=h.get_all(name).iter();values.next().map_or(optional,|v|v.as_bytes()==value.as_bytes()) && values.next().is_none()};
        let read=req.method()==axum::http::Method::GET || req.method()==axum::http::Method::HEAD;
        let site=header::HeaderName::from_static("sec-fetch-site");
        let local=matches(header::HOST,&host,false)&&matches(header::ORIGIN,&origin,read) && (matches(site.clone(),"same-origin",true)||matches(site,"none",false));
        let json=req.method()!=axum::http::Method::POST || h.get(header::CONTENT_TYPE).is_some_and(|v|v.as_bytes().split(|&b|b==b';').next()==Some(b"application/json"));
        let authenticated = !req.uri().path().starts_with("/api/") || h.get_all(header::COOKIE).iter().filter_map(|v|v.to_str().ok())
            .flat_map(|v|v.split(';')).any(|part|part.trim()==cookie);
        async move {
            if !local || !json {return StatusCode::FORBIDDEN.into_response();}
            if !authenticated {
                return (StatusCode::FORBIDDEN, Json(json!({"code":"session_required","error":"This studio address was already used. Switch to the open studio tab, or press Ctrl+C in the terminal and run the review command again for a fresh address."}))).into_response();
            }
            let mut res=next.run(req).await;let h=res.headers_mut();h.insert(header::CACHE_CONTROL,header::HeaderValue::from_static("no-store"));h.insert(header::X_CONTENT_TYPE_OPTIONS,header::HeaderValue::from_static("nosniff"));h.insert(header::CONTENT_SECURITY_POLICY,header::HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"));res
        }
    }));
    Ok((router, format!("http://{address}/#t={token}")))
}
