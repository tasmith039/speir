//! microsearch: a small search server that speaks a strict subset of the Elasticsearch API.
mod aggs;
mod analysis;
mod api;
mod dates;
mod docs;
mod error;
mod index;
mod intervals;
mod mapping;
mod nested;
mod phrase;
mod porter;
mod query;
mod search;

use api::{Body, Engine, Request};
use axum::http::{HeaderMap, StatusCode, header};
use base64::Engine as _;
use error::EsError;
use std::sync::Arc;
use std::time::Duration;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

const MAX_BODY: usize = 100 << 20;

struct App { engine: Engine, auth: Option<String> }

fn env(k: &str, default: &str) -> String { std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.into()) }

fn main() {
    let (listen, data) = (env("MICROSEARCH_LISTEN", "127.0.0.1:9200"), env("MICROSEARCH_DATA", "data"));
    // `microsearch health` is the container's health check: the image has no curl.
    if std::env::args().nth(1).as_deref() == Some("health") {
        let port = listen.rsplit(':').next().unwrap_or("9200");
        std::process::exit(std::net::TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().expect("port"), Duration::from_secs(2)).is_err() as i32);
    }
    let password = env("MICROSEARCH_PASSWORD", "");
    let auth = (!password.is_empty()).then(|| base64::engine::general_purpose::STANDARD.encode(format!("{}:{password}", env("MICROSEARCH_USERNAME", "elastic"))));
    let engine = Engine::open(data.clone().into()).unwrap_or_else(|e| { eprintln!("can't open {data}: {}", e.reason); std::process::exit(1) });
    let app = Arc::new(App { engine, auth });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(16).thread_keep_alive(Duration::from_secs(5)).enable_all().build().expect("runtime");
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&listen).await.unwrap_or_else(|e| { eprintln!("can't listen on {listen}: {e}"); std::process::exit(1) });
        eprintln!("microsearch {} on http://{listen}, data in {data}, {}", env!("CARGO_PKG_VERSION"), if app.auth.is_some() { "password required" } else { "no password" });
        let ticking = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let app = ticking.clone();
                let _ = tokio::task::spawn_blocking(move || for i in app.engine.each() { if let Err(e) = i.tick() { eprintln!("[{}] {}", i.name, e.reason) } }).await;
            }
        });
        let (serving, router) = (app.clone(), axum::Router::new().fallback(move |req: axum::extract::Request| serve(app.clone(), req)));
        let _ = axum::serve(listener, router).with_graceful_shutdown(shutdown()).await;
        for i in serving.engine.each() { if let Err(e) = i.refresh() { eprintln!("[{}] {}", i.name, e.reason) } }
        eprintln!("stopped");
    });
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
    tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
    // Clients keep connections open; don't wait for them for long.
    tokio::spawn(async { tokio::time::sleep(Duration::from_secs(5)).await; std::process::exit(0) });
}

fn authorised(app: &App, h: &HeaderMap) -> bool {
    let Some(want) = &app.auth else { return true };
    let got = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Basic ")).unwrap_or("");
    got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0
}

async fn serve(app: Arc<App>, req: axum::extract::Request) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    // Newer clients ask for "application/vnd.elasticsearch+json; compatible-with=9" and expect it back.
    let json_type = parts.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).filter(|a| a.starts_with("application/vnd.elasticsearch+json")).map(|a| a.split(',').next().unwrap().to_string()).unwrap_or_else(|| "application/json".into());
    let respond = |status: u16, body: Body| {
        let (kind, bytes) = match body { Body::Json(v) => (json_type.clone(), v.to_string()), Body::Text(t) => ("text/plain; charset=UTF-8".into(), t), Body::Empty => (json_type.clone(), String::new()) };
        let mut b = axum::response::Response::builder().status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)).header(header::CONTENT_TYPE, kind).header("X-elastic-product", "Elasticsearch");
        if status == 401 { b = b.header(header::WWW_AUTHENTICATE, "Basic realm=\"microsearch\"") }
        b.body(axum::body::Body::from(bytes)).expect("valid response")
    };
    let fail = |e: EsError| respond(e.status, Body::Json(e.response()));
    if !authorised(&app, &parts.headers) { return fail(EsError::new(401, "security_exception", "missing or wrong username and password")) }
    if parts.headers.get(header::CONTENT_ENCODING).is_some_and(|e| e != "identity") { return fail(EsError::new(415, "unsupported_operation_exception", "microsearch doesn't support compressed requests")) }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else { return fail(EsError::new(413, "content_too_long_exception", format!("the request is larger than {} MB, or was cut off", MAX_BODY >> 20))) };
    let r = Request { method: parts.method.to_string(), path: parts.uri.path().to_string(), query: parts.uri.query().unwrap_or("").to_string(), body: bytes.into() };
    match tokio::task::spawn_blocking(move || app.engine.handle(&r)).await {
        Ok(r) => respond(r.status, r.body),
        Err(e) => fail(EsError::internal(format!("the request crashed: {e}"))),
    }
}
