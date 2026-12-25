//! The HTTP API: routes, parameters and response shapes.
use crate::analysis::Analyzers;
use crate::contexts::{self, Contexts, Scroll, invalid};
use crate::error::{EsError, Res};
use crate::fields::{About, Fetch};
use crate::filter::FilterPath;
use crate::index::{Found, How, Index, OpType, Written, conflict};
use crate::info;
use crate::ingest::{Incoming, Processors};
use crate::keys::{self, Access, Keys, Need};
use crate::mapping::Mapping;
use crate::search::{self, Frozen, Page, Paging};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

mod jobs;
mod synonyms;

/// Reported to clients that check it. The API follows Elasticsearch 9.
const ES_VERSION: &str = "9.6.0";
/// Parameters that only shape the request or that can't matter with one shard. Anything else unknown is an error.
const HARMLESS: [&str; 20] = ["pretty", "human", "error_trace", "timeout", "master_timeout", "wait_for_active_shards", "ignore_unavailable", "allow_no_indices", "expand_wildcards", "preference", "request_cache", "search_type", "require_alias", "include_type_name", "filter_path", "ignore_throttled", "max_concurrent_shard_requests", "pre_filter_shard_size", "allow_partial_search_results", "ccs_minimize_roundtrips"];
/// Parameters that say which records, in Lucene's query language.
const QUERY: [&str; 6] = ["q", "df", "analyzer", "analyze_wildcard", "lenient", "default_operator"];
/// Parameters that say what to return of a record.
const SOURCE: [&str; 4] = ["_source", "_source_includes", "_source_excludes", "stored_fields"];
const FLAGS: [&str; 5] = ["explain", "version", "seq_no_primary_term", "track_scores", "include_named_queries_score"];

pub struct Engine {
    root: PathBuf,
    indexes: RwLock<BTreeMap<String, Arc<Index>>>,
    creating: Mutex<()>,
    ids: AtomicU64,
    seed: std::hash::RandomState,
    pub keys: Keys,
    /// Without a password everybody may do everything, so keys would promise something they can't keep.
    pub locked: bool,
    pub processors: Processors,
    contexts: Contexts,
    tasks: jobs::Tasks,
}

pub struct Request { pub method: String, pub path: String, pub query: String, pub body: Vec<u8>, pub who: Access }
pub struct Response { pub status: u16, pub body: Body }
pub enum Body { Json(Value), Text(String), Empty }
impl Response {
    fn ok(v: Value) -> Res<Self> { Ok(Response { status: 200, body: Body::Json(v) }) }
    fn with(status: u16, v: Value) -> Res<Self> { Ok(Response { status, body: Body::Json(v) }) }
    fn head(found: bool) -> Res<Self> { Ok(Response { status: if found { 200 } else { 404 }, body: Body::Empty }) }
}

fn decode(s: &str, plus: bool) -> Res<String> {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match b[i] {
            b'%' => { let hex = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()).ok_or_else(|| EsError::bad(format!("bad % escape in [{s}]")))?; out.push(hex); i += 3; continue }
            b'+' if plus => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| EsError::bad("the URL isn't UTF-8"))
}

struct Params(HashMap<String, String>);
impl Params {
    fn parse(q: &str) -> Res<Self> {
        q.split('&').filter(|p| !p.is_empty()).map(|p| { let (k, v) = p.split_once('=').unwrap_or((p, "")); Ok((decode(k, true)?, decode(v, true)?)) }).collect::<Res<_>>().map(Params)
    }
    fn check(&self, path: &str, allowed: &[&str]) -> Res<()> {
        if let Some("" | "true") = self.get("require_alias") { return Err(EsError::unsupported("[require_alias]: it has no aliases")) }
        if self.get("realtime") == Some("false") { return Err(EsError::unsupported("[realtime=false]: a record is always read as it was last saved")) }
        match self.0.keys().find(|k| !allowed.contains(&k.as_str()) && !HARMLESS.contains(&k.as_str())) { Some(k) => Err(EsError::bad(format!("request [{path}] contains a parameter Speir doesn't support: [{k}]"))), None => Ok(()) }
    }
    fn get(&self, k: &str) -> Option<&str> { self.0.get(k).map(String::as_str) }
    fn refresh(&self) -> Res<bool> { match self.get("refresh") { None | Some("false") => Ok(false), Some("" | "true" | "wait_for") => Ok(true), Some(x) => Err(EsError::bad(format!("Unknown value for refresh: [{x}]."))) } }
    fn forced(&self) -> bool { matches!(self.get("refresh"), Some("" | "true")) }
    fn flag(&self, k: &str) -> Res<bool> { match self.get(k) { None | Some("false") => Ok(false), Some("" | "true") => Ok(true), Some(v) => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))) } }
    fn list(&self, k: &str) -> Vec<&str> { self.get(k).into_iter().flat_map(|v| v.split(',')).filter(|v| !v.is_empty()).collect() }
    fn number(&self, k: &str) -> Res<Option<u64>> { if let Some(v) = self.get(k).filter(|v| v.parse::<i64>().is_ok_and(|n| n < 0)) { return Err(EsError::bad(format!("[{k}] parameter cannot be negative, found [{v}]"))) } self.get(k).map(|v| v.parse().map_err(|_| EsError::bad(format!("Failed to parse int parameter [{k}] with value [{v}]")))).transpose() }
    fn how(&self) -> Res<How<'_>> { Ok(How { routing: self.get("routing"), if_seq: if_seq(self.number("if_seq_no")?, self.number("if_primary_term")?)?, version: None }) }
    /// Whether an index that isn't there or is closed counts as one without records.
    fn ignores(&self, e: &EsError) -> Res<bool> { Ok(self.flag("ignore_unavailable")? && self.get("allow_no_indices") != Some("false") && missing(e)) }
    /// `?q=…` as a query.
    fn query(&self) -> Res<Option<Value>> {
        let Some(q) = self.get("q") else {
            return match QUERY.iter().find(|k| self.get(k).is_some()) { Some(k) => Err(EsError::bad(format!("the request contains parameters [{k}] but missing query string parameter 'q'."))), None => Ok(None) };
        };
        let mut o = json!({"query": q});
        for (k, name) in [("df", "default_field"), ("analyzer", "analyzer"), ("default_operator", "default_operator")] { if let Some(v) = self.get(k) { o[name] = json!(v) } }
        for k in ["analyze_wildcard", "lenient"] { if self.get(k).is_some() { o[k] = json!(self.flag(k)?) } }
        Ok(Some(json!({"query_string": o})))
    }
    /// What `_source…` parameters ask for, as it would be in a body.
    fn source(&self) -> Option<Value> {
        let s = self.get("_source");
        match (s, self.get("_source_includes"), self.get("_source_excludes")) { (None, None, None) => None, (Some("false"), ..) => Some(json!(false)), (Some("true" | ""), None, None) => Some(json!(true)), (_, i, e) => Some(json!({"includes": i.or(s.filter(|s| !["true", ""].contains(s))), "excludes": e})) }
    }
    fn shown(&self) -> Res<Shown> { Shown::parse(self.source().as_ref(), self.get("stored_fields").map(|_| json!(self.list("stored_fields"))).as_ref()) }
    /// Search options in the URL go before those in the body.
    fn search(&self, b: &mut Value) -> Res<()> {
        for k in ["size", "from", "terminate_after"] { if let Some(n) = self.number(k)? { b[k] = json!(n) } }
        for k in FLAGS { if self.get(k).is_some() { b[k] = json!(self.flag(k)?) } }
        for k in ["stored_fields", "docvalue_fields"] { if self.get(k).is_some() { b[k] = json!(self.list(k)) } }
        if let Some(v) = self.get("track_total_hits") { b["track_total_hits"] = v.parse::<i64>().map(|n| json!(n)).or_else(|_| self.flag("track_total_hits").map(|f| json!(f)))? }
        if let Some(s) = self.source() { b["_source"] = s }
        if self.get("sort").is_some() { b["sort"] = self.list("sort").into_iter().map(|s| match s.rsplit_once(':') { Some((f, o)) => json!({f: {"order": o}}), None => json!(s) }).collect() }
        if let Some(q) = self.query()? { b["query"] = q }
        Ok(())
    }
}

fn json_body(b: &[u8]) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) { return Ok(json!({})) }
    serde_json::from_slice(b).map_err(|e| EsError::parse(format!("the request body isn't valid JSON: {e}")))
}
fn need_body(b: &[u8]) -> Res<Value> { if b.is_empty() { Err(EsError::parse("request body is required")) } else { json_body(b) } }

fn check_index_name(n: &str) -> Res<()> {
    let bad = n.is_empty() || n.len() > 255 || n.starts_with(['-', '_', '+', '.']) || n.chars().any(|c| c.is_uppercase() || c.is_control() || " \"*\\<|,>/?#:".contains(c));
    if n.starts_with('<') { return Err(EsError::unsupported(format!("date math in index names ([{n}])"))) }
    if n.starts_with('.') && n.len() > 2 { return Err(EsError::unsupported(format!("index names that start with a dot ([{n}])"))) }
    if bad { return Err(EsError::new(400, "invalid_index_name_exception", format!("Invalid index name [{n}]: use lowercase letters, digits, - and _, starting with a letter or digit"))) }
    Ok(())
}

fn written(index: &str, w: &Written, p: &Params) -> Value {
    let mut v = json!({"_index": index, "_id": w.id, "_version": w.version, "result": w.result, "_shards": {"total": 1, "successful": if w.result == "noop" { 0 } else { 1 }, "failed": 0}, "_seq_no": w.seq, "_primary_term": 1});
    if p.forced() { v["forced_refresh"] = json!(true) }
    v
}
fn write_status(w: &Written) -> u16 { match w.result { "created" => 201, "not_found" => 404, _ => 200 } }

struct Op { action: &'static str, index: String, id: Option<String>, pipeline: Option<String>, routing: Option<String>, if_seq: Option<(u64, u64)>, shown: Option<Shown>, body: Value }

/// `if_seq_no` and `if_primary_term` go together.
fn if_seq(seq: Option<u64>, term: Option<u64>) -> Res<Option<(u64, u64)>> {
    let bad = |why: String| Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {why};")));
    match (seq, term) { (None, None) => Ok(None), (Some(s), Some(t)) => Ok(Some((s, t))), (Some(_), None) => bad("ifSeqNo is set, but primary term is [0]".into()), (None, Some(t)) => bad(format!("ifSeqNo is unassigned, but primary term is [{t}]")) }
}

/// What to return of a record that's read by its id.
struct Shown { source: search::SourceFilter, fetch: Fetch }
impl Shown {
    fn parse(source: Option<&Value>, stored: Option<&Value>) -> Res<Self> {
        let fetch = Fetch::parse(&stored.map(|v| ("stored_fields".to_string(), v.clone())).into_iter().collect())?;
        let mut s = search::SourceFilter::parse(source)?;
        if source.is_none() && fetch.hides_source() { s.off = true }
        Ok(Shown { source: s, fetch })
    }
    fn show(&self, index: &str, id: &str, doc: Option<Found>, m: &Mapping) -> Res<Value> {
        let Some(d) = doc else { return Ok(json!({"_index": index, "_id": id, "found": false})) };
        let mut v = json!({"_index": index, "_id": id, "_version": d.version, "_seq_no": d.seq, "_primary_term": 1});
        if let Some(r) = &d.routing { v["_routing"] = json!(r) }
        v["found"] = json!(true);
        self.fetch.add(m, &About { index, id, version: d.version, seq: d.seq, routing: d.routing.as_deref(), ignored: &[] }, &d.source, None, &mut v)?;
        if let Some(s) = self.source.apply(d.source) { v["_source"] = s }
        Ok(v)
    }
    /// The same, inside the answer to something else.
    fn embed(&self, id: &str, doc: Option<Found>, m: &Mapping) -> Res<Value> {
        let mut v = self.show("", id, doc, m)?;
        for k in ["_index", "_id", "_version", "_routing"] { v.as_object_mut().unwrap().shift_remove(k); }
        Ok(v)
    }
}

/// An index, as far as whoever asks may see it. Everything that reads records goes through this.
struct View { ix: Arc<Index>, only: Option<Value> }
impl View {
    fn count(&self, query: Option<&Value>) -> Res<u64> { search::count(&self.ix, query, self.only.as_ref()) }
    fn get(&self, id: &str, routing: Option<&str>) -> Res<Option<Found>> { search::record(&self.ix, id, routing, self.only.as_ref()) }
}

impl Engine {
    pub fn open(root: PathBuf, locked: bool, processors: Processors) -> Res<Self> {
        std::fs::create_dir_all(&root)?;
        synonyms::load(&root)?;
        let mut indexes = BTreeMap::new();
        for e in std::fs::read_dir(&root)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(".new-") || name.starts_with(".deleted-") { std::fs::remove_dir_all(e.path())?; continue }
            if !e.path().join("meta.json").exists() { continue }
            indexes.insert(name.clone(), Arc::new(Index::open(&root, &name)?));
        }
        let keys = Keys::open(root.join("_keys.json"))?;
        if !locked && !keys.is_empty() { return Err(EsError::internal("there are API keys, but SPEIR_PASSWORD isn't set. Without it anyone could read everything the keys protect. Set it, or delete _keys.json")) }
        Ok(Engine { root, indexes: RwLock::new(indexes), creating: Mutex::new(()), ids: AtomicU64::new(0), seed: Default::default(), keys, locked, processors, contexts: Contexts::default(), tasks: jobs::Tasks::default() })
    }
    /// Runs every second.
    pub fn tick(&self) {
        for i in self.each() { if let Err(e) = i.tick() { eprintln!("[{}] {}", i.name, e.reason) } }
        self.contexts.tick();
    }
    pub fn each(&self) -> Vec<Arc<Index>> { self.indexes.read().unwrap().values().cloned().collect() }

    fn new_id(&self) -> String {
        use base64::Engine as _;
        let now = chrono::Utc::now().timestamp_micros() as u64;
        let mut h = self.seed.build_hasher();
        h.write_u64(now);
        h.write_u64(self.ids.fetch_add(1, Ordering::Relaxed));
        let bytes: Vec<u8> = now.to_be_bytes()[1..].iter().copied().chain(h.finish().to_be_bytes()).collect();
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// The only way for a request to reach an index: with what it needs it for.
    fn view(&self, who: &Access, name: &str, need: Need) -> Res<View> {
        let only = who.to(name, need)?;
        Ok(View { ix: self.find(name)?, only })
    }
    fn index(&self, who: &Access, name: &str, need: Need) -> Res<Arc<Index>> { Ok(self.view(who, name, need)?.ix) }
    fn find(&self, name: &str) -> Res<Arc<Index>> {
        if name.contains(['*', ',']) || name == "_all" { return Err(EsError::unsupported(format!("several indexes in one request ([{name}])"))) }
        if name.starts_with('<') || name.contains(':') { return Err(EsError::unsupported(format!("date math and other clusters in index names ([{name}])"))) }
        self.indexes.read().unwrap().get(name).cloned().ok_or_else(|| EsError::no_index(name))
    }
    fn create(&self, name: &str, body: &Value) -> Res<Arc<Index>> {
        check_index_name(name)?;
        for k in body.as_object().ok_or_else(|| EsError::parse("the index definition must be a JSON object"))?.keys() { if !["mappings", "settings"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] when creating an index"))) } }
        let _one_at_a_time = self.creating.lock().unwrap();
        let mapping = Mapping::create(body.get("mappings"), body.get("settings"))?;
        if let Some(p) = mapping.default_pipeline() { self.processors.check(p)? }
        if self.indexes.read().unwrap().contains_key(name) { let mut e = EsError::new(400, "resource_already_exists_exception", format!("index [{name}] already exists")); e.index = Some(name.into()); return Err(e) }
        let index = Arc::new(Index::create(&self.root, name, &self.new_id(), mapping)?);
        self.indexes.write().unwrap().insert(name.into(), index.clone());
        Ok(index)
    }
    /// Elasticsearch creates an index on its first write.
    fn index_for_writing(&self, who: &Access, name: &str) -> Res<Arc<Index>> {
        match self.index(who, name, Need::Write) {
            Err(e) if e.status == 404 => { who.to(name, Need::Create)?; self.create(name, &json!({})).or_else(|e| if e.kind == "resource_already_exists_exception" { self.find(name) } else { Err(e) }) }
            r => r,
        }
    }

    /// Whether a request may have to wait for a processor.
    pub fn may_process(&self, method: &str, path: &str) -> bool {
        !self.processors.is_empty() && matches!(method, "PUT" | "POST") && ["/_doc", "/_create", "/_bulk", "/_simulate", "/_update_by_query", "/_reindex"].iter().any(|p| path.contains(p))
    }

    pub fn handle(self: &Arc<Self>, r: &Request) -> Response {
        match self.route(r) {
            Ok(mut resp) => {
                if r.method == "HEAD" { resp.body = Body::Empty }
                if let (Body::Json(v), Some(f)) = (&mut resp.body, Params::parse(&r.query).ok().and_then(|p| FilterPath::parse(p.get("filter_path")?))) { *v = f.apply(v.take()) }
                resp
            }
            Err(e) => Response { status: e.status, body: if r.method == "HEAD" { Body::Empty } else { Body::Json(e.response()) } },
        }
    }

    fn route(self: &Arc<Self>, r: &Request) -> Res<Response> {
        let parts = r.path.split('/').filter(|p| !p.is_empty()).map(|p| decode(p, false)).collect::<Res<Vec<_>>>()?;
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let p = Params::parse(&r.query)?;
        let m = r.method.as_str();
        let path = r.path.as_str();
        let who = &r.who;
        match (m, parts.as_slice()) {
            ("GET" | "HEAD", []) => Response::ok(json!({"name": "speir", "cluster_name": "speir", "cluster_uuid": "speir", "version": {"number": ES_VERSION, "build_flavor": "default", "build_type": "docker", "build_hash": env!("CARGO_PKG_VERSION"), "build_date": "2026-12-22T00:00:00Z", "build_snapshot": false, "lucene_version": "10.0.0", "minimum_wire_compatibility_version": "8.19.0", "minimum_index_compatibility_version": "8.0.0"}, "tagline": "You Know, for Search"})),
            ("GET", ["_cluster", "health"]) => { p.check(path, &["wait_for_status", "wait_for_no_relocating_shards", "wait_for_no_initializing_shards", "wait_for_nodes", "wait_for_events", "level"])?; let n = self.each().len(); Response::ok(json!({"cluster_name": "speir", "status": "green", "timed_out": false, "number_of_nodes": 1, "number_of_data_nodes": 1, "active_primary_shards": n, "active_shards": n, "relocating_shards": 0, "initializing_shards": 0, "unassigned_shards": 0, "active_shards_percent_as_number": 100.0})) }
            ("GET", ["_cat", "indices"]) => self.cat(who, &p, path),
            ("GET" | "POST", ["_analyze"]) => self.analyze(None, &json_body(&r.body)?),
            ("GET" | "POST", [i, "_analyze"]) => self.analyze(Some(&*self.index(who, i, Need::Metadata)?), &json_body(&r.body)?),
            ("POST" | "PUT", ["_bulk"]) => self.bulk(who, None, &r.body, &p, path),
            ("POST" | "PUT", [i, "_bulk"]) => self.bulk(who, Some(i), &r.body, &p, path),
            ("GET" | "POST", ["_mget"]) => self.mget(who, None, &need_body(&r.body)?, &p, path),
            ("GET" | "POST", [i, "_mget"]) => self.mget(who, Some(i), &need_body(&r.body)?, &p, path),
            ("GET" | "POST", ["_msearch"]) => self.msearch(who, None, &r.body, &p, path),
            ("GET" | "POST", [i, "_msearch"]) => self.msearch(who, Some(i), &r.body, &p, path),
            ("GET" | "POST", ["_refresh" | "_flush"]) => { p.check(path, &[])?; who.everything("refresh every index at once")?; for i in self.each().iter().filter(|i| !i.is_closed()) { i.refresh()? } Response::ok(json!({"_shards": {"total": 1, "successful": 1, "failed": 0}})) }
            ("GET" | "POST", [i, "_refresh" | "_flush"]) => { p.check(path, &[])?; let ix = self.index(who, i, Need::Write).or_else(|_| self.index(who, i, Need::Manage))?; ix.check_open()?; ix.refresh()?; Response::ok(json!({"_shards": {"total": 1, "successful": 1, "failed": 0}})) }
            ("GET" | "POST", ["_search"] | [_, "_search"]) => {
                p.check(path, &[&QUERY[..], &SOURCE, &FLAGS, &["size", "from", "terminate_after", "track_total_hits", "docvalue_fields", "sort", "stats", "routing", "rest_total_hits_as_int", "scroll"]].concat())?;
                let mut b = json_body(&r.body)?;
                if !b.is_object() { return Err(EsError::parse("the search body must be a JSON object")) }
                p.search(&mut b)?;
                Response::ok(self.search(who, parts.first().copied().filter(|_| parts.len() == 2), b, &p, false)?)
            }
            ("GET" | "POST" | "DELETE", ["_search", "scroll", rest @ ..]) if rest.len() < 2 => {
                p.check(path, &["scroll", "scroll_id", "rest_total_hits_as_int"])?;
                let body = json_body(&r.body)?;
                if let Some(k) = body.as_object().ok_or_else(|| EsError::parse("Malformed content, must start with an object"))?.keys().find(|k| *k != "scroll_id" && (*k != "scroll" || m == "DELETE")) { return Err(EsError::bad(format!("Unknown parameter [{k}] in request body or parameter is of the wrong type"))) }
                let listed: Vec<&str> = match &body["scroll_id"] { Value::Null => rest.first().copied().or(p.get("scroll_id")).into_iter().flat_map(|s| s.split(',')).collect(), Value::String(s) => vec![s.as_str()], Value::Array(a) if m == "DELETE" => a.iter().filter_map(Value::as_str).collect(), _ => return Err(EsError::bad("scroll_id must be text")) };
                if m == "DELETE" {
                    if listed.is_empty() { invalid(&["no scroll ids specified".into()])? }
                    let all = listed == ["_all"];
                    if all { who.everything("close every scroll")? }
                    let n = if all { self.contexts.close_scrolls() } else { self.contexts.close(who, &listed, true)? };
                    return Response::with(if n == 0 && !all { 404 } else { 200 }, json!({"succeeded": true, "num_freed": n}))
                }
                let Some(id) = listed.first() else { return Err(invalid(&["scrollId is missing".into()]).unwrap_err()) };
                Response::ok(self.next_page(who, id, body["scroll"].as_str().or(p.get("scroll")), &p)?)
            }
            ("POST", [i, "_pit"]) => {
                p.check(path, &["keep_alive", "routing"])?;
                if let Some(k) = json_body(&r.body)?.as_object().into_iter().flat_map(|o| o.keys()).next() { return Err(EsError::unsupported(format!("[{k}] in [_pit]"))) }
                let Some(keep) = p.get("keep_alive") else { return Err(invalid(&["[keep_alive] is not specified".into()]).unwrap_err()) };
                let keep = contexts::keep("keep_alive", keep)?;
                let of = match self.view(who, i, Need::Read).and_then(|v| Frozen::new(v.ix, v.only)) { Err(e) if p.ignores(&e)? => None, f => Some(f?) };
                let n = of.is_some() as u8;
                Response::ok(json!({"id": self.contexts.open(who, of, keep, None)?, "_shards": {"total": n, "successful": n, "skipped": 0, "failed": 0}}))
            }
            ("DELETE", ["_pit"]) => {
                p.check(path, &[])?;
                let body = need_body(&r.body)?;
                if let Some(k) = body.as_object().ok_or_else(|| EsError::parse("Malformed content, must start with an object"))?.keys().find(|k| *k != "id") { return Err(EsError::parse(format!("[close_point_in_time_request] unknown field [{k}]"))) }
                let id = body["id"].as_str().ok_or_else(|| EsError::bad("Required [id]"))?;
                let n = self.contexts.close(who, &[id], false)?;
                Response::with(if n == 0 { 404 } else { 200 }, json!({"succeeded": n > 0, "num_freed": n}))
            }
            ("POST", ["_reindex"]) => self.reindex(who, &need_body(&r.body)?, &p, path),
            (_, ["_tasks", rest @ ..]) => self.task(m, rest, r, &p, path),
            ("GET" | "POST", [i, "_count"]) => {
                p.check(path, &[&QUERY[..], &["routing"]].concat())?;
                let query = self.query_of(&r.body, &p, path)?;
                Response::ok(json!({"count": self.view(who, i, Need::Read)?.count(query.as_ref())?, "_shards": {"total": 1, "successful": 1, "skipped": 0, "failed": 0}}))
            }
            ("GET" | "POST", [i, "_explain", id]) => {
                p.check(path, &[&QUERY[..], &SOURCE, &["routing"]].concat())?;
                let query = self.query_of(&r.body, &p, path)?.ok_or_else(|| EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: query is missing;"))?;
                let view = self.view(who, i, Need::Read)?;
                let Some(e) = search::explain(&view.ix, id, &query, view.only.as_ref())? else { return Response::with(404, json!({"_index": i, "_id": id, "matched": false})) };
                let mut out = json!({"_index": i, "_id": id, "matched": crate::explain::matched(&e), "explanation": e});
                if SOURCE.iter().any(|k| p.get(k).is_some()) { out["get"] = p.shown()?.embed(id, view.get(id, p.get("routing"))?, &view.ix.mapping())? }
                Response::ok(out)
            }
            ("GET" | "POST", [i, "_validate", "query"]) => {
                p.check(path, &[&QUERY[..], &["explain", "rewrite", "all_shards"]].concat())?;
                // Whoever may only see the fields doesn't see any records.
                let view = self.view(who, i, Need::Read).or_else(|_| Ok::<_, EsError>(View { only: Some(json!({"match_none": {}})), ..self.view(who, i, Need::Metadata)? }))?;
                let body = if r.body.is_empty() { json!({"query": p.query()?.unwrap_or(json!({"match_all": {}}))}) } else { json_body(&r.body)? };
                Response::ok(info::validate(&view.ix, &body, view.only.as_ref(), p.flag("explain")? || p.flag("rewrite")? || p.flag("all_shards")?, p.flag("all_shards")?)?)
            }
            ("GET" | "POST", [i, "_field_caps"]) => {
                p.check(path, &["fields", "include_unmapped", "include_empty_fields", "filters", "types"])?;
                if p.get("include_empty_fields") == Some("false") { return Err(EsError::unsupported("[include_empty_fields=false]")) }
                let body = json_body(&r.body)?;
                if let Some(k) = body.as_object().into_iter().flat_map(|o| o.keys()).find(|k| *k != "fields") { return Err(EsError::unsupported(format!("[{k}] in [_field_caps]"))) }
                let fields = match &body["fields"] { Value::Null => p.list("fields"), Value::String(s) => vec![s.as_str()], Value::Array(a) => a.iter().filter_map(Value::as_str).collect(), _ => return Err(EsError::parse("[fields] must be a name or a list of names")) };
                if fields.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no fields specified;")) }
                // Whoever sees only some of the records doesn't hear about the fields of the others.
                let ix = match self.view(who, i, Need::Read) { Ok(v) if v.only.is_none() => v.ix, _ => self.index(who, i, Need::Metadata)? };
                ix.check_open()?;
                Response::ok(info::field_caps(i, &ix.mapping(), &fields, &p.list("filters"), &p.list("types"))?)
            }
            ("GET", [i, "_stats", rest @ ..]) if rest.len() < 2 => {
                p.check(path, &["level", "forbid_closed_indices"])?;
                if p.get("level").is_some_and(|l| l == "shards") { return Err(EsError::unsupported("[level=shards]")) }
                let metrics: Vec<&str> = rest.iter().flat_map(|m| m.split(',')).collect();
                let ix = self.index(who, i, Need::Monitor)?;
                ix.check_open()?;
                Response::ok(info::stats(&ix, &metrics, path)?)
            }
            ("POST", [i, "_close"]) => {
                p.check(path, &[])?;
                let ix = self.index(who, i, Need::Manage)?;
                let was_open = !ix.is_closed();
                if was_open { ix.set_closed(true)?; self.contexts.forget(&ix) }
                Response::ok(json!({"acknowledged": true, "shards_acknowledged": was_open, "indices": if was_open { json!({*i: {"closed": true}}) } else { json!({}) }}))
            }
            ("POST", [i, "_open"]) => { p.check(path, &[])?; let ix = self.index(who, i, Need::Manage)?; if ix.is_closed() { self.open_again(&ix)? } Response::ok(json!({"acknowledged": true, "shards_acknowledged": true})) }
            ("POST", [i, "_delete_by_query" | "_update_by_query"]) => self.by_query(who, i, parts[1] == "_update_by_query", &r.body, &p, path),
            ("GET" | "HEAD", [i, "_mapping"]) => { p.check(path, &[])?; let ix = match self.index(who, i, Need::Metadata) { Err(e) if e.status == 404 && p.flag("ignore_unavailable")? && p.get("allow_no_indices") != Some("false") => return Response::ok(json!({})), ix => ix? }; Response::ok(json!({ix.name.clone(): {"mappings": ix.mapping().json}})) }
            ("PUT" | "POST", [i, "_mapping"]) => { p.check(path, &[])?; self.index(who, i, Need::Manage)?.put_mapping(&need_body(&r.body)?)?; Response::ok(json!({"acknowledged": true})) }
            ("GET", [i, "_settings"]) => { p.check(path, &[])?; let ix = self.index(who, i, Need::Metadata)?; Response::ok(json!({ix.name.clone(): {"settings": settings(&ix)}})) }
            ("PUT", [i, "_settings"]) => {
                p.check(path, &[])?;
                let ix = self.index(who, i, Need::Manage)?;
                let body = need_body(&r.body)?;
                let new = crate::mapping::normalise_settings(Some(body.get("settings").unwrap_or(&body)))?;
                if let Some((k, _)) = new.as_object().into_iter().flatten().find(|(k, _)| !crate::mapping::can_change(k)) { return Err(EsError::bad(format!("Can't update non dynamic settings [[index.{k}]] for open indices [[{i}]]"))) }
                if let Some(n) = new["default_pipeline"].as_str().filter(|n| *n != "_none") { self.processors.check(n)? }
                ix.put_settings(&new)?;
                Response::ok(json!({"acknowledged": true}))
            }
            (_, [i, "_doc" | "_create", id]) => self.document(m, i, Some(id), parts[1] == "_create", r, &p),
            ("POST", [i, "_doc"]) => self.document(m, i, None, false, r, &p),
            ("GET" | "HEAD", [i, "_source", id]) => {
                p.check(path, &["_source", "_source_includes", "_source_excludes", "realtime", "refresh", "routing"])?;
                match self.view(who, i, Need::Read)?.get(id, p.get("routing"))? { Some(d) => Response::ok(p.shown()?.source.apply(d.source).unwrap_or(json!({}))), None => Err(EsError::new(404, "resource_not_found_exception", format!("Document not found [{i}]/[{id}]"))) }
            }
            ("POST", [i, "_update", id]) => {
                p.check(path, &["refresh", "retry_on_conflict", "routing", "if_seq_no", "if_primary_term", "_source", "_source_includes", "_source_excludes"])?;
                let (ix, body) = (self.index_for_writing(who, i)?, need_body(&r.body)?);
                let shown = body.get("_source").cloned().or(p.source()).map(|s| Shown::parse(Some(&s), None)).transpose()?.filter(|s| !s.source.off);
                let mut w = ix.begin()?;
                let done = w.update(id, &body, p.how()?)?;
                let mut out = written(i, &done, &p);
                if let Some(s) = shown { out["get"] = s.embed(id, w.get(id)?, &ix.mapping())? }
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), out)
            }
            // There are none, but clients look before they copy.
            ("GET", ["_data_stream", name]) if !name.contains('*') => { p.check(path, &[])?; Err(EsError::no_index(name)) }
            ("GET", ["_data_stream", ..]) => { p.check(path, &[])?; Response::ok(json!({"data_streams": []})) }
            (_, ["_synonyms", rest @ ..]) => self.synonyms(m, rest, r, &p, path),
            ("GET" | "POST", [i, "_reload_search_analyzers"]) => self.reload(who, i, r, &p, path),
            (_, ["_security", rest @ ..]) => self.security(m, rest, r, &p, path),
            (_, ["_ingest", "pipeline", rest @ ..]) => self.pipelines(m, rest, r, &p, path),
            ("HEAD", [i]) if !i.starts_with('_') => match self.index(who, i, Need::Metadata) { Err(e) if e.status != 404 => Err(e), found => Response::head(found.is_ok()) },
            ("GET", [i]) if !i.starts_with('_') => { p.check(path, &[])?; let ix = self.index(who, i, Need::Metadata)?; Response::ok(json!({ix.name.clone(): {"aliases": {}, "mappings": ix.mapping().json, "settings": settings(&ix)}})) }
            ("PUT", [i]) if !i.starts_with('_') => { p.check(path, &[])?; who.to(i, Need::Create)?; self.create(i, &json_body(&r.body)?)?; Response::ok(json!({"acknowledged": true, "shards_acknowledged": true, "index": i})) }
            ("DELETE", [i]) if !i.starts_with('_') => {
                p.check(path, &[])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                let ix = self.index(who, i, Need::Manage)?;
                ix.delete()?;
                self.indexes.write().unwrap().remove(*i);
                self.contexts.forget(&ix);
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// The query of a request that has nothing but a query, in its body or in its URL.
    fn query_of(&self, body: &[u8], p: &Params, path: &str) -> Res<Option<Value>> {
        let b = json_body(body)?;
        if let Some(k) = b.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?.keys().find(|k| *k != "query") { return Err(EsError::parse(format!("request does not support [{k}]"))) }
        if !body.is_empty() && let Some(k) = QUERY.iter().find(|k| p.get(k).is_some()) { return Err(EsError::bad(format!("request [{path}] contains unrecognized parameter: [{k}]"))) }
        Ok(b.get("query").cloned().or(p.query()?))
    }

    fn document(&self, m: &str, i: &str, id: Option<&str>, create: bool, r: &Request, p: &Params) -> Res<Response> {
        match m {
            "PUT" | "POST" => {
                p.check(&r.path, &["refresh", "op_type", "pipeline", "routing", "if_seq_no", "if_primary_term"])?;
                let op = match p.get("op_type") { _ if create => OpType::Create, Some("create") => OpType::Create, None | Some("index") => OpType::Index, Some(x) => return Err(EsError::bad(format!("opType must be 'create' or 'index', found: [{x}]"))) };
                let (refresh, how) = (p.refresh()?, p.how()?);
                if op == OpType::Create && how.if_seq.is_some() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: create operations do not support compare and set. use index instead;")) }
                let mut body = need_body(&r.body)?;
                let ix = self.index_for_writing(&r.who, i)?;
                let id = id.map_or_else(|| self.new_id(), str::to_string);
                if let Some(name) = pipeline(p.get("pipeline"), &ix) { body = self.processors.run(&name, &[Incoming { index: i, id: &id, source: &body }]).remove(0)? }
                let mut w = ix.begin()?;
                let done = w.put(&id, &body, op, how)?;
                w.finish(refresh)?;
                Response::with(write_status(&done), written(i, &done, &p))
            }
            "GET" | "HEAD" if !create => {
                p.check(&r.path, &[&SOURCE[..], &["realtime", "refresh", "routing", "version"]].concat())?;
                let (shown, id) = (p.shown()?, id.unwrap());
                let view = self.view(&r.who, i, Need::Read)?;
                let doc = view.get(id, p.get("routing"))?;
                if let (Some(d), Some(v)) = (&doc, p.number("version")?) && d.version != v { return Err(conflict(i, format!("[{id}]: version conflict, current version [{}] is different than the one provided [{v}]", d.version))) }
                Response::with(if doc.is_some() { 200 } else { 404 }, shown.show(i, id, doc, &view.ix.mapping())?)
            }
            "DELETE" if !create => {
                p.check(&r.path, &["refresh", "routing", "if_seq_no", "if_primary_term"])?;
                let ix = self.index(&r.who, i, Need::Write)?;
                let mut w = ix.begin()?;
                let done = w.delete(id.unwrap(), p.how()?)?;
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), written(i, &done, &p))
            }
            _ => Err(EsError::unsupported(format!("{m} {}", r.path))),
        }
    }

    fn bulk(&self, who: &Access, default: Option<&str>, body: &[u8], p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["refresh", "pipeline", "routing", "_source", "_source_includes", "_source_excludes"])?;
        let (refresh, started) = (p.refresh()?, std::time::Instant::now());
        // Read the whole request before changing anything, so a malformed one does nothing.
        let mut ops = vec![];
        let mut lines = body.split(|b| *b == b'\n').enumerate().filter(|(_, l)| !l.iter().all(u8::is_ascii_whitespace));
        while let Some((n, line)) = lines.next() {
            let bad = |why: &str| EsError::bad(format!("Malformed action/metadata line [{}], {why}", n + 1));
            let head: Value = serde_json::from_slice(line).map_err(|e| bad(&e.to_string()))?;
            let Some((action, meta)) = head.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()) else { return Err(bad("expected FIELD_NAME but found [END_OBJECT]")) };
            let action = match action.as_str() { "index" => "index", "create" => "create", "update" => "update", "delete" => "delete", x => return Err(bad(&format!("unknown action [{x}]"))) };
            for k in meta.as_object().ok_or_else(|| bad("expected an object"))?.keys() { if !["_index", "_id", "retry_on_conflict", "require_alias", "pipeline", "routing", "if_seq_no", "if_primary_term", "_source"].contains(&k.as_str()) { return Err(bad(&format!("Speir doesn't support [{k}]"))) } }
            if meta["require_alias"] == true { return Err(EsError::unsupported("[require_alias]: it has no aliases")) }
            let index = meta["_index"].as_str().or(default).ok_or_else(|| bad("index is missing"))?.to_string();
            let id = match &meta["_id"] { Value::Null => None, Value::String(s) => Some(s.clone()), v @ Value::Number(_) => Some(v.to_string()), _ => return Err(bad("[_id] must be a string")) };
            if id.is_none() && ["update", "delete"].contains(&action) { return Err(bad("an id is required")) }
            let pipeline = match &meta["pipeline"] { Value::Null => p.get("pipeline").map(str::to_string), Value::String(s) => Some(s.clone()), _ => return Err(bad("[pipeline] must be a string")) };
            if action == "update" && pipeline.is_some() { return Err(bad("Speir doesn't support [pipeline] with update")) }
            let body = if action == "delete" { Value::Null } else {
                let (n, line) = lines.next().ok_or_else(|| bad("the record is missing"))?;
                serde_json::from_slice(line).map_err(|e| EsError::bad(format!("line {} isn't valid JSON: {e}", n + 1)))?
            };
            let id = id.or_else(|| Some(self.new_id()));
            let routing = match &meta["routing"] { Value::Null => p.get("routing").map(str::to_string), Value::String(s) => Some(s.clone()), v @ Value::Number(_) => Some(v.to_string()), _ => return Err(bad("[routing] must be a string")) };
            let number = |k: &str| -> Res<Option<u64>> { match &meta[k] { Value::Null => Ok(None), v => v.as_u64().map(Some).ok_or_else(|| bad(&format!("[{k}] must be a whole number"))) } };
            let if_seq = if_seq(number("if_seq_no")?, number("if_primary_term")?)?;
            if action == "create" && if_seq.is_some() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: create operations do not support compare and set. use index instead;")) }
            let shown = if action != "update" { None } else { body.get("_source").or(meta.get("_source")).cloned().or(p.source()).map(|s| Shown::parse(Some(&s), None)).transpose()?.filter(|s| !s.source.off) };
            ops.push(Op { action, index, id, pipeline, routing, if_seq, shown, body });
        }
        if ops.is_empty() { return Err(EsError::parse("request body is required")) }
        // Each index's writes happen in order under one lock and are made durable together.
        let mut by_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (n, op) in ops.iter().enumerate() { by_index.entry(op.index.clone()).or_default().push(n) }
        let mut items = vec![Value::Null; ops.len()];
        let mut errors = false;
        for (name, which) in &by_index {
            let only_deletes = which.iter().all(|n| ops[*n].action == "delete");
            let ix = if only_deletes { self.index(who, name, Need::Write) } else { self.index_for_writing(who, name) }.and_then(|ix| ix.check_open().map(|_| ix));
            // Before taking the index's write lock: a processor can be slow.
            let refused = ix.as_ref().map(|ix| self.process(ix, &mut ops, which)).unwrap_or_default();
            let mut item = |n: usize, r: Res<(Written, Option<Value>)>| {
                let op = &ops[n];
                let mut v = match &r { Ok((w, None)) => written(name, w, p), Ok((w, Some(get))) => { let mut v = written(name, w, p); v["get"] = get.clone(); v } Err(e) => { errors = true; json!({"_index": name, "_id": op.id, "error": e.body()}) } };
                v["status"] = json!(match &r { Ok((w, _)) => write_status(w), Err(e) => e.status });
                items[n] = json!({op.action: v});
            };
            let ix = match ix { Ok(ix) => ix, Err(e) => { for n in which { item(*n, Err(e.clone())) } continue } };
            let mut w = ix.begin()?;
            for n in which {
                let op = &ops[*n];
                if let Some(e) = refused.get(n) { item(*n, Err(e.clone())); continue }
                let id = op.id.as_deref().expect("every operation has an id by now");
                let how = How { routing: op.routing.as_deref(), if_seq: op.if_seq, version: None };
                let done = match op.action { "delete" => w.delete(id, how), "update" => w.update(id, &op.body, how), "create" => w.put(id, &op.body, OpType::Create, how), _ => w.put(id, &op.body, OpType::Index, how) };
                item(*n, done.and_then(|d| Ok((d, op.shown.as_ref().map(|s| s.embed(id, w.get(id)?, &ix.mapping())).transpose()?))));
            }
            w.finish(refresh)?;
        }
        Response::ok(json!({"errors": errors, "took": started.elapsed().as_millis() as u64, "items": items}))
    }

    /// Replace the records of a bulk request with what their processors make of them. Returns the ones that failed.
    fn process(&self, ix: &Index, ops: &mut [Op], which: &[usize]) -> HashMap<usize, EsError> {
        let mut by_pipeline: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for n in which { if let Some(name) = pipeline(ops[*n].pipeline.as_deref(), ix).filter(|_| ["index", "create"].contains(&ops[*n].action)) { by_pipeline.entry(name).or_default().push(*n) } }
        let mut refused = HashMap::new();
        for (name, which) in by_pipeline {
            let docs: Vec<Incoming> = which.iter().map(|n| Incoming { index: &ops[*n].index, id: ops[*n].id.as_deref().unwrap_or_default(), source: &ops[*n].body }).collect();
            for (n, done) in which.into_iter().zip(self.processors.run(&name, &docs)) { match done { Ok(v) => ops[n].body = v, Err(e) => { refused.insert(n, e); } } }
        }
        refused
    }

    fn security(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        if !self.locked { return Err(EsError::bad("API keys need a password: start Speir with SPEIR_PASSWORD. Without one everybody can read and change everything")) }
        if let ("GET", ["_authenticate"]) = (m, rest) { p.check(path, &[])?; return Response::ok(keys::who(&r.who)) }
        // As in Elasticsearch, a key can't make another one that could do more. Here it can't make any.
        if let Access::Key(_) = r.who { return Err(EsError::new(403, "security_exception", "only the password can manage API keys, not another API key")) }
        match (m, rest) {
            ("POST" | "PUT", ["api_key"]) => {
                p.check(path, &["refresh"])?;
                let names: Vec<String> = self.each().iter().map(|i| i.name.clone()).collect();
                Response::ok(self.keys.create(&need_body(&r.body)?, |index, q| self.find(index).and_then(|ix| search::count(&ix, Some(q), None)).map(|_| ()), &names)?)
            }
            ("GET", ["api_key"]) => { p.check(path, &["id", "name", "owner"])?; Response::ok(self.keys.list(p.get("id"), p.get("name"))?) }
            ("DELETE", ["api_key"]) => { p.check(path, &[])?; Response::ok(self.keys.delete(&need_body(&r.body)?)?) }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    fn pipelines(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &[])?;
        r.who.everything("use _ingest")?;
        let show = |n: &str| json!({"description": "Set with SPEIR_PROCESSORS when Speir starts", "processors": [], "name": n});
        match (m, rest) {
            ("GET", []) => Response::ok(Value::Object(self.processors.names().map(|n| (n.to_string(), show(n))).collect())),
            ("GET", [name]) => { if self.processors.check(name).is_err() { return Response::with(404, json!({})) } Response::ok(json!({*name: show(name)})) }
            ("GET" | "POST", [name, "_simulate"]) => {
                self.processors.check(name)?;
                let body = need_body(&r.body)?;
                let docs = body["docs"].as_array().ok_or_else(|| EsError::parse("[docs] required property is missing"))?;
                let named: Vec<(&str, &str)> = docs.iter().map(|d| (d["_index"].as_str().unwrap_or("_index"), d["_id"].as_str().unwrap_or("_id"))).collect();
                if docs.iter().any(|d| !d["_source"].is_object()) { return Err(EsError::parse("every one of [docs] needs a [_source] object")) }
                let incoming: Vec<Incoming> = docs.iter().zip(&named).map(|(d, (index, id))| Incoming { index, id, source: &d["_source"] }).collect();
                let out: Vec<Value> = self.processors.run(name, &incoming).into_iter().zip(&named).map(|(done, (index, id))| match done { Ok(s) => json!({"doc": {"_index": index, "_id": id, "_version": "-3", "_source": s}}), Err(e) => json!({"error": e.body()}) }).collect();
                Response::ok(json!({"docs": out}))
            }
            ("PUT" | "DELETE", [_]) => Err(EsError::unsupported("changing pipelines over the API; they are set with SPEIR_PROCESSORS when it starts")),
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// A search in an index, in a point in time, or the first page of a scroll. `name` is what the address or the header says.
    fn search(&self, who: &Access, name: Option<&str>, mut b: Value, p: &Params, ignore: bool) -> Res<Value> {
        let Some(o) = b.as_object_mut() else { return Err(EsError::parse("the search body must be a JSON object")) };
        let mut take = |k: &str| o.shift_remove(k).filter(|v| !v.is_null());
        let (pit, slice) = (take("pit"), take("slice").map(|s| contexts::slice(&s)).transpose()?);
        let given = |k: &str| b.get(k).is_some_and(|v| !v.is_null());
        let mut wrong: Vec<String> = vec![];
        if let Some(keep) = p.get("scroll") {
            let keep = contexts::keep("scroll", keep)?;
            if b.get("track_total_hits").is_some_and(|t| t != true && !t.is_null()) { wrong.push("disabling [track_total_hits] is not allowed in a scroll context".into()) }
            if b["from"].as_u64().is_some_and(|n| n > 0) { wrong.push("using [from] is not allowed in a scroll context".into()) }
            if b.get("size").is_some_and(|n| n.as_u64() == Some(0)) { wrong.push("[size] cannot be [0] in a scroll context".into()) }
            if given("rescore") { wrong.push("using [rescore] is not allowed in a scroll context".into()) }
            if p.get("request_cache").is_some_and(|c| c != "false") { wrong.push("[request_cache] cannot be used in a scroll context".into()) }
            if given("search_after") { wrong.push("[search_after] cannot be used in a scroll context".into()) }
            if given("collapse") { wrong.push("cannot use `collapse` in a scroll context".into()) }
            if pit.is_some() { wrong.push("using [point in time] is not allowed in a scroll context".into()) }
            invalid(&wrong)?;
            if let Some(n) = b["size"].as_u64().filter(|n| *n > search::MAX_WINDOW as u64) { return Err(too_large(n as usize)) }
            let started = std::time::Instant::now();
            let mut page = Page::new(Paging::Scroll, slice, None);
            let of = match self.view(who, need_name(name)?, Need::Read).and_then(|v| Frozen::new(v.ix, v.only)) { Err(e) if ignore || p.ignores(&e)? => None, f => Some(f?) };
            let found = match &of { Some(f) => Some(f.page(&b, &mut page)?), None => None };
            // These are only on the first page.
            for k in ["aggs", "aggregations", "suggest"] { b.as_object_mut().unwrap().shift_remove(k); }
            let id = self.contexts.open(who, of, keep, Some(Scroll { body: b, page }))?;
            return answer(Some(("_scroll_id", &id)), started, found, p);
        }
        let Some(pit) = pit else {
            if slice.is_some() { invalid(&["[slice] can only be used with [scroll] or [point-in-time] requests".into()])? }
            if p.flag("rest_total_hits_as_int")? { match &b["track_total_hits"] { Value::Null => b["track_total_hits"] = json!(true), Value::Bool(_) => {}, n => return Err(EsError::bad(format!("[rest_total_hits_as_int] cannot be used if the tracking of total hits is not accurate, got {n}"))) } }
            return match self.view(who, need_name(name)?, Need::Read).and_then(|v| search::search(&v.ix, &b, v.only.as_ref())) {
                Ok(r) => as_number(r, p),
                Err(e) if (ignore && missing(&e)) || p.ignores(&e)? => as_number(contexts::nothing(json!(0.0)), p),
                Err(e) => Err(e),
            }
        };
        let pit = pit.as_object().ok_or_else(|| EsError::parse("[pit] must be an object"))?;
        if let Some(k) = pit.keys().find(|k| *k != "id" && *k != "keep_alive") { return Err(EsError::parse(format!("[pit] unknown field [{k}]"))) }
        let id = pit.get("id").and_then(Value::as_str).ok_or_else(|| EsError::bad("point in time id is not provided"))?;
        if name.is_some() { wrong.push("[indices] cannot be used with point in time. Do not specify any index with point in time.".into()) }
        for (k, what) in [("ignore_unavailable", "indicesOptions"), ("allow_no_indices", "indicesOptions"), ("expand_wildcards", "indicesOptions"), ("routing", "routing"), ("preference", "preference")] { if p.get(k).is_some() && !wrong.iter().any(|w| w.starts_with(&format!("[{what}]"))) { wrong.push(format!("[{what}] cannot be used with point in time")) } }
        invalid(&wrong)?;
        let keep = pit.get("keep_alive").and_then(Value::as_str).map(|k| contexts::keep("keep_alive", k)).transpose()?;
        let context = self.contexts.get(who, id, false)?;
        context.used(keep);
        let started = std::time::Instant::now();
        let mut found = None;
        if let Some(f) = &context.of {
            let mut same = b.clone();
            for k in ["search_after", "size", "track_total_hits"] { same.as_object_mut().unwrap().shift_remove(k); }
            let same = json!([same, slice]).to_string();
            let total = context.counted.lock().unwrap().as_ref().filter(|(k, _)| *k == same).map(|(_, n)| *n);
            let mut page = Page::new(Paging::Moment, slice, total);
            found = Some(f.page(&b, &mut page)?);
            if let Some(n) = page.total { *context.counted.lock().unwrap() = Some((same, n)) }
        }
        context.used(None);
        answer(Some(("pit_id", id)), started, found, p)
    }

    /// The next page of a scroll. Without `keep` it's the last one that's asked for.
    fn next_page(&self, who: &Access, id: &str, keep: Option<&str>, p: &Params) -> Res<Value> {
        let keep = keep.map(|k| contexts::keep("scroll", k)).transpose()?;
        let context = self.contexts.get(who, id, true)?;
        context.used(keep);
        let started = std::time::Instant::now();
        let found = match (&context.of, &context.scroll) {
            // One at a time: two requests at once get two different pages.
            (Some(f), Some(scroll)) => { let mut s = scroll.lock().map_err(|_| EsError::internal("an earlier page of this scroll crashed"))?; let Scroll { body, page } = &mut *s; Some(f.page(body, page)?) }
            _ => None,
        };
        context.used(None);
        if keep.is_none() { self.contexts.close(who, &[id], true)?; }
        answer(keep.map(|_| ("_scroll_id", id)), started, found, p)
    }

    fn mget(&self, who: &Access, default: Option<&str>, body: &Value, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &[&SOURCE[..], &["realtime", "refresh", "routing"]].concat())?;
        let common = p.shown()?;
        let list: Vec<Value> = match (body["ids"].as_array(), body["docs"].as_array()) { (Some(ids), None) => ids.iter().map(|i| json!({"_id": i})).collect(), (None, Some(d)) => d.clone(), (None, None) => vec![], _ => return Err(EsError::parse("[_mget] needs either [ids] or [docs]")) };
        if list.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no documents to get;")) }
        let mut docs = vec![];
        for d in list {
            if let Some(k) = d.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["_index", "_id", "_source", "routing", "stored_fields"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [_mget]"))) }
            let index = d["_index"].as_str().or(default).ok_or_else(|| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: index is missing for doc {};", docs.len())))?;
            let id = d["_id"].as_str().map(str::to_string).or_else(|| d["_id"].as_i64().map(|n| n.to_string())).ok_or_else(|| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: id is missing for doc {};", docs.len())))?;
            let own = (d.get("_source").is_some() || d.get("stored_fields").is_some()).then(|| Shown::parse(d.get("_source"), d.get("stored_fields"))).transpose()?;
            let routing = d["routing"].as_str().map(str::to_string).or_else(|| d["routing"].as_i64().map(|n| n.to_string())).or(p.get("routing").map(str::to_string));
            docs.push(match self.view(who, index, Need::Read).and_then(|v| own.as_ref().unwrap_or(&common).show(index, &id, v.get(&id, routing.as_deref())?, &v.ix.mapping())) { Ok(doc) => doc, Err(e) => json!({"_index": index, "_id": id, "error": e.body()}) });
        }
        Response::ok(json!({"docs": docs}))
    }

    fn msearch(&self, who: &Access, default: Option<&str>, body: &[u8], p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["max_concurrent_searches", "rest_total_hits_as_int", "routing"])?;
        let lines: Vec<&[u8]> = body.split(|b| *b == b'\n').collect();
        let lines = lines.strip_suffix(&[&b""[..]]).unwrap_or(&lines);
        if lines.is_empty() || !lines.len().is_multiple_of(2) { return Err(EsError::parse("[_msearch] needs a header line and a body line for each search")) }
        let started = std::time::Instant::now();
        let responses: Vec<Value> = lines.chunks(2).map(|c| {
            let run = || -> Res<Value> {
                let head = json_body(c[0])?;
                for k in head.as_object().into_iter().flat_map(|o| o.keys()) { if k != "index" && k != "routing" && !HARMLESS.contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in an [_msearch] header"))) } }
                let name = match &head["index"] { Value::String(s) => Some(s.as_str()), Value::Array(a) if a.len() == 1 => a[0].as_str(), Value::Null => default, _ => return Err(EsError::unsupported("several indexes in one search")) };
                let mut r = self.search(who, name, json_body(c[1])?, p, head["ignore_unavailable"] == true)?;
                r["status"] = json!(200);
                Ok(r)
            };
            // One malformed search fails the whole request; one that can't run only fails itself.
            run().or_else(|e| if e.kind == "parsing_exception" || e.reason.starts_with("[rest_total_hits_as_int]") { Err(e) } else { Ok(e.response()) })
        }).collect::<Res<_>>()?;
        Response::ok(json!({"took": started.elapsed().as_millis() as u64, "responses": responses}))
    }

    fn analyze(&self, ix: Option<&Index>, b: &Value) -> Res<Response> {
        const PARTS: [&str; 3] = ["tokenizer", "filter", "char_filter"];
        if let Some(k) = b.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["analyzer", "text", "field", "normalizer"].contains(&k.as_str()) && !PARTS.contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [_analyze]"))) }
        let cant = |why: &str| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {why};"));
        let mapping = ix.map(|i| i.mapping());
        let texts = match &b["text"] { Value::String(s) => vec![s.as_str()], Value::Array(a) if !a.is_empty() => a.iter().filter_map(Value::as_str).collect(), _ => return Err(cant("text is missing")) };
        let parts = PARTS.iter().any(|k| !b[*k].is_null());
        if parts && !b["analyzer"].is_null() { return Err(cant("tokenizer/analyze should be null if analyzer is specified")) }
        if parts && !b["normalizer"].is_null() && !b["tokenizer"].is_null() { return Err(cant("tokenizer/analyze should be null if normalizer is specified")) }
        let field = b["field"].as_str().and_then(|f| mapping.as_ref()?.field(f));
        let normalizer = match (b["normalizer"].as_str(), field.as_ref().map(|f| &f.ty)) { (Some(n), _) => Some(n), (None, Some(crate::mapping::Type::Keyword { normalizer, .. })) if b["analyzer"].is_null() && !parts => normalizer.as_deref(), _ => None };
        if let Some(n) = normalizer {
            let m = mapping.as_ref().ok_or_else(|| cant("index is required if normalizer is specified"))?;
            if !m.analyzers.has_normalizer(n) { return Err(EsError::bad(format!("failed to find normalizer under [{n}]"))) }
            let mut from = 0;
            let tokens: Vec<Value> = texts.iter().enumerate().map(|(i, t)| { let start = from; let end = start + t.encode_utf16().count(); from = end + 1; json!({"token": m.analyzers.normalize(n, t), "start_offset": start, "end_offset": end, "type": "word", "position": i * 101}) }).collect();
            return Response::ok(json!({"tokens": tokens}));
        }
        let analyzer = if parts {
            // Without a tokenizer the text stays in one piece.
            let settings = mapping.as_ref().map_or(Value::Null, |m| m.settings.clone());
            let some = |k: &str| b.get(k).filter(|v| !v.is_null());
            Analyzers::described(&settings, some("char_filter"), some("tokenizer"), some("filter"))?
        } else {
            let of_field = field.map(|f| match &f.ty { crate::mapping::Type::Text { analyzer, .. } => analyzer.clone(), _ => "keyword".into() });
            let usual = || mapping.as_ref().filter(|_| b["field"].is_null()).map_or("standard", |m| m.analyzers.usual()).to_string();
            let name = b["analyzer"].as_str().map(str::to_string).or(of_field).unwrap_or_else(usual);
            let found = match &mapping { Some(m) => m.analyzers.get(&name), None => Analyzers::default().get(&name) };
            found.map_err(|e| if e.kind == "mapper_parsing_exception" { EsError::bad(format!("failed to find {}analyzer [{name}]", if mapping.is_none() { "global " } else { "" })) } else { EsError::bad(e.reason) })?
        };
        // Each text goes on where the one before it ended. Offsets count UTF-16 units, as Java and JavaScript strings do.
        let (mut tokens, mut place, mut from) = (vec![], 0, 0);
        for text in texts {
            let words = analyzer.words(text);
            let units = |to: usize| text[..to].encode_utf16().count();
            for w in &words.list {
                let mut t = json!({"token": w.text, "start_offset": from + units(w.start), "end_offset": from + units(w.end), "type": w.kind, "position": place + w.place});
                if w.len > 1 { t["positionLength"] = json!(w.len) }
                tokens.push(t);
            }
            place += words.next + analyzer.gap().unwrap_or(100) as i32;
            from += text.encode_utf16().count() + 1;
        }
        Response::ok(json!({"tokens": tokens}))
    }

    fn cat(&self, who: &Access, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["format", "v", "bytes", "s", "h"])?;
        for k in ["s", "h"] { if p.get(k).is_some() { return Err(EsError::unsupported(format!("[{k}] in [_cat/indices]"))) } }
        let rows: Vec<Map<String, Value>> = self.each().iter().filter(|i| who.to(&i.name, Need::Monitor).is_ok()).map(|i| {
            if i.is_closed() { return [("health", "green"), ("status", "close"), ("index", &i.name), ("uuid", &i.uuid), ("pri", "1"), ("rep", "0")].into_iter().map(|(k, v)| (k.to_string(), json!(v))).chain(["docs.count", "docs.deleted", "store.size", "pri.store.size"].map(|k| (k.to_string(), Value::Null))).collect() }
            let (s, size) = (i.searcher(), i.size_bytes().to_string());
            let deleted: u64 = s.segment_readers().iter().map(|r| r.num_deleted_docs() as u64).sum();
            [("health", "green".into()), ("status", "open".into()), ("index", i.name.clone()), ("uuid", i.uuid.clone()), ("pri", "1".into()), ("rep", "0".into()), ("docs.count", s.num_docs().to_string()), ("docs.deleted", deleted.to_string()), ("store.size", size.clone()), ("pri.store.size", size)].into_iter().map(|(k, v)| (k.to_string(), Value::String(v))).collect()
        }).collect();
        if p.get("format") == Some("json") { return Response::ok(json!(rows)) }
        let mut text = String::new();
        if p.get("v").is_some_and(|v| v != "false") && let Some(r) = rows.first() { text += &(r.keys().cloned().collect::<Vec<_>>().join(" ") + "\n") }
        for r in &rows { text += &(r.values().map(|v| v.as_str().unwrap_or("")).collect::<Vec<_>>().join(" ") + "\n") }
        Ok(Response { status: 200, body: Body::Text(text) })
    }
}

/// Elasticsearch keeps every setting as a text.
fn texts(v: &Value) -> Value {
    match v { Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), texts(v))).collect(), Value::Array(a) => a.iter().map(texts).collect(), Value::String(_) | Value::Null => v.clone(), _ => json!(v.to_string()) }
}
fn settings(ix: &Index) -> Value {
    // As they were sent, also the ones that do nothing here.
    let mut s = json!({"number_of_shards": "1", "number_of_replicas": "0", "uuid": ix.uuid, "provided_name": ix.name});
    for (k, v) in ix.mapping().settings.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
        let (mut at, mut names) = (&mut s, k.split('.').peekable());
        while let Some(n) = names.next() { if names.peek().is_some() { if !at[n].is_object() { at[n] = json!({}) } at = &mut at[n] } else { at[n] = texts(v) } }
    }
    json!({"index": s})
}
/// The processor for a record: the one the request names, or else the index's own. `_none` is none.
fn pipeline(asked: Option<&str>, ix: &Index) -> Option<String> {
    match asked { Some("_none") => None, Some(p) => Some(p.into()), None => ix.mapping().default_pipeline().map(str::to_string) }
}
/// The index isn't there or is closed, which is what `ignore_unavailable` is about.
fn missing(e: &EsError) -> bool { ["index_not_found_exception", "index_closed_exception"].contains(&e.kind) }
fn need_name(name: Option<&str>) -> Res<&str> { name.ok_or_else(|| EsError::unsupported("searching every index at once; use /index/_search")) }
fn too_large(n: usize) -> EsError {
    let most = search::MAX_WINDOW;
    EsError::bad(format!("Batch size is too large, size must be less than or equal to: [{most}] but was [{n}]. Scroll batch sizes cost as much memory as result windows so they are controlled by the [index.max_result_window] index level setting."))
}
/// With `rest_total_hits_as_int`, the total is only a number.
fn as_number(mut r: Value, p: &Params) -> Res<Value> {
    if p.flag("rest_total_hits_as_int")? { r["hits"]["total"] = r["hits"]["total"].get("value").cloned().unwrap_or(json!(-1)) }
    Ok(r)
}
/// What a page of a scroll or of a point in time says, which begins with how to go on.
fn answer(id: Option<(&str, &str)>, started: std::time::Instant, found: Option<Value>, p: &Params) -> Res<Value> {
    let mut r = json!({});
    if let Some((k, id)) = id { r[k] = json!(id) }
    let rest = match found { None => contexts::nothing(json!(0.0)), Some(f) => { let mut v = json!({"took": started.elapsed().as_millis() as u64, "timed_out": false, "_shards": {"total": 1, "successful": 1, "skipped": 0, "failed": 0}}); if let (Some(v), Value::Object(f)) = (v.as_object_mut(), f) { v.extend(f) } v } };
    if let (Some(r), Value::Object(rest)) = (r.as_object_mut(), rest) { r.extend(rest) }
    as_number(r, p)
}
