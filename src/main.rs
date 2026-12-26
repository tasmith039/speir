//! Speir: a small search server that speaks a strict subset of the Elasticsearch API.
mod ahead;
mod aggs;
mod alike;
mod analysis;
mod breaks;
mod api;
mod asks;
mod columns;
mod contexts;
mod complete;
mod dates;
mod docs;
mod document;
mod error;
mod features;
mod explain;
mod fields;
mod filter;
mod geo;
mod index;
mod info;
mod ingest;
mod intervals;
mod ip;
mod json;
mod keys;
mod late;
mod look;
mod mapping;
mod heap;
mod highlight;
mod marks;
mod near;
mod nested;
mod numbers;
mod painless;
mod phrase;
mod places;
mod porter;
mod query;
mod ranges;
mod runtime;
mod regexp;
mod score;
mod scripts;
mod search;
mod shapes;
mod spans;
mod strings;
mod suggest;
mod vectors;
mod within;
mod zones;

use api::{Body, Engine, Request};
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, header};
use base64::Engine as _;
use error::EsError;
use keys::Access;
use std::sync::Arc;
use std::time::Duration;

#[global_allocator]
static ALLOC: painless::limits::Counted = painless::limits::Counted;

/// `mi_option_purge_delay` in mimalloc.h, which the crate has no name for.
const PURGE_DELAY: i32 = 15;
/// Give freed memory back at once. Otherwise each thread keeps some until it's busy again, and with a small memory
/// limit that leaves so little to cache files with that a report can take a hundred times as long.
fn give_memory_back() { unsafe { libmimalloc_sys::mi_option_set(PURGE_DELAY, 0) } }

const MAX_BODY: usize = 100 << 20;

/// Requests that wait for a processor at the same time. More wait their turn without a thread, so searches always have some.
const PROCESSING: usize = 8;

struct App { engine: Arc<Engine>, auth: Option<String>, processing: tokio::sync::Semaphore }

fn env(k: &str, default: &str) -> String { std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.into()) }

fn main() {
    give_memory_back();
    let (listen, data) = (env("SPEIR_LISTEN", "127.0.0.1:9200"), env("SPEIR_DATA", "data"));
    // `speir health` is the container's health check: the image has no curl.
    if std::env::args().nth(1).as_deref() == Some("health") {
        let port = listen.rsplit(':').next().unwrap_or("9200");
        std::process::exit(std::net::TcpStream::connect_timeout(&format!("127.0.0.1:{port}").parse().expect("port"), Duration::from_secs(2)).is_err() as i32);
    }
    let password = env("SPEIR_PASSWORD", "");
    let auth = (!password.is_empty()).then(|| base64::engine::general_purpose::STANDARD.encode(format!("{}:{password}", env("SPEIR_USERNAME", "elastic"))));
    let seconds = env("SPEIR_PROCESSOR_TIMEOUT", "60").parse().unwrap_or_else(|_| { eprintln!("SPEIR_PROCESSOR_TIMEOUT must be a number of seconds"); std::process::exit(1) });
    let processors = ingest::Processors::parse(&env("SPEIR_PROCESSORS", ""), Duration::from_secs(seconds)).unwrap_or_else(|e| { eprintln!("SPEIR_PROCESSORS: {e}"); std::process::exit(1) });
    let engine = Engine::open(data.clone().into(), auth.is_some(), processors).unwrap_or_else(|e| { eprintln!("can't open {data}: {}", e.reason); std::process::exit(1) });
    let app = Arc::new(App { engine: Arc::new(engine), auth, processing: tokio::sync::Semaphore::new(PROCESSING) });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(16).thread_stack_size(painless::limits::STACK).thread_keep_alive(Duration::from_secs(5)).enable_all().build().expect("runtime");
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&listen).await.unwrap_or_else(|e| { eprintln!("can't listen on {listen}: {e}"); std::process::exit(1) });
        eprintln!("speir {} on http://{listen}, data in {data}, {}", env!("CARGO_PKG_VERSION"), if app.auth.is_some() { "password required" } else { "no password" });
        let ticking = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let app = ticking.clone();
                let _ = tokio::task::spawn_blocking(move || app.engine.tick()).await;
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

/// Who is asking, or nobody if the password or key is wrong.
fn authenticate(app: &App, h: &HeaderMap) -> Option<Access> {
    let Some(want) = &app.auth else { return Some(Access::Full) };
    let (kind, got) = h.get(header::AUTHORIZATION)?.to_str().ok()?.split_once(' ')?;
    if kind.eq_ignore_ascii_case("ApiKey") { return app.engine.keys.check(got) }
    (kind.eq_ignore_ascii_case("Basic") && got.len() == want.len() && got.bytes().zip(want.bytes()).fold(0, |a, (x, y)| a | (x ^ y)) == 0).then_some(Access::Full)
}

/// How long whoever downloads a backup can take none of it.
const STALLED: Duration = Duration::from_secs(300);
/// What's sent of it, as it comes from the thread that reads the files.
struct Download { parts: tokio::sync::mpsc::Receiver<std::io::Result<Bytes>>, left: u64 }
impl http_body::Body for Download {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<std::io::Result<http_body::Frame<Bytes>>>> {
        self.parts.poll_recv(cx).map(|p| p.map(|p| p.map(|b| { self.left -= b.len() as u64; http_body::Frame::data(b) })))
    }
    fn size_hint(&self) -> http_body::SizeHint { http_body::SizeHint::with_exact(self.left) }
}
struct Upload(tokio::sync::mpsc::Sender<std::io::Result<Bytes>>, tokio::runtime::Handle);
impl std::io::Write for Upload {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        match self.1.block_on(async { tokio::time::timeout(STALLED, self.0.send(Ok(Bytes::copy_from_slice(b)))).await }) { Ok(Ok(())) => Ok(b.len()), _ => Err(std::io::ErrorKind::BrokenPipe.into()) }
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
/// Send a backup while it's read. When that fails halfway, less arrives than was announced, which is an error for any client.
fn download(b: api::backup::Backup) -> axum::response::Response {
    let ((send, parts), left) = (tokio::sync::mpsc::channel(4), b.size);
    let name = chrono::Utc::now().format("speir-%Y-%m-%d-%H%M%S.tar");
    let mut to = Upload(send, tokio::runtime::Handle::current());
    std::thread::spawn(move || {
        let done = { let mut all = std::io::BufWriter::with_capacity(256 << 10, &mut to); b.write(&mut all).and_then(|()| std::io::Write::flush(&mut all)) };
        if let Err(e) = done { eprintln!("a backup was cut off: {e}"); let _ = to.0.try_send(Err(e)); }
    });
    let headers = [(header::CONTENT_TYPE, "application/x-tar".to_string()), (header::CONTENT_LENGTH, left.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))];
    axum::response::IntoResponse::into_response((headers, axum::body::Body::new(Download { parts, left })))
}

async fn serve(app: Arc<App>, req: axum::extract::Request) -> axum::response::Response {
    let (parts, body) = req.into_parts();
    // Newer clients ask for "application/vnd.elasticsearch+json; compatible-with=9" and expect it back.
    let json_type = parts.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).filter(|a| a.starts_with("application/vnd.elasticsearch+json")).map(|a| a.split(',').next().unwrap().to_string()).unwrap_or_else(|| "application/json".into());
    let respond = |status: u16, body: Body| {
        if let Body::Backup(b) = body { return download(b) }
        let (kind, bytes) = match body { Body::Json(v) => (json_type.clone(), v.to_string()), Body::Text(t) => ("text/plain; charset=UTF-8".into(), t), Body::Empty | Body::Backup(_) => (json_type.clone(), String::new()) };
        let mut b = axum::response::Response::builder().status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)).header(header::CONTENT_TYPE, kind).header("X-elastic-product", "Elasticsearch");
        if status == 401 { b = b.header(header::WWW_AUTHENTICATE, "Basic realm=\"speir\"") }
        b.body(axum::body::Body::from(bytes)).expect("valid response")
    };
    let fail = |e: EsError| respond(e.status, Body::Json(e.response()));
    let Some(who) = authenticate(&app, &parts.headers) else { return fail(EsError::new(401, "security_exception", "missing or wrong password or API key")) };
    if parts.headers.get(header::CONTENT_ENCODING).is_some_and(|e| e != "identity") { return fail(EsError::new(415, "unsupported_operation_exception", "Speir doesn't support compressed requests")) }
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else { return fail(EsError::new(413, "content_too_long_exception", format!("the request is larger than {} MB, or was cut off", MAX_BODY >> 20))) };
    let r = Request { method: parts.method.to_string(), path: parts.uri.path().to_string(), query: parts.uri.query().unwrap_or("").to_string(), body: bytes.into(), who };
    let _turn = if app.engine.may_process(&r.method, &r.path) { app.processing.acquire().await.ok() } else { None };
    let handler = app.clone();
    match tokio::task::spawn_blocking(move || handler.engine.handle(&r)).await {
        Ok(r) => respond(r.status, r.body),
        Err(e) => fail(EsError::internal(format!("the request crashed: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    /// If another version of mimalloc numbers its options differently, this finds another default.
    #[test]
    fn the_right_allocator_option() {
        let get = || unsafe { libmimalloc_sys::mi_option_get(super::PURGE_DELAY) };
        assert!([10, 1000].contains(&get()), "{}", get());
        super::give_memory_back();
        assert_eq!(get(), 0);
    }
}
