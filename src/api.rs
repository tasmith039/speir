//! The HTTP API: routes, parameters and response shapes.
use crate::error::{EsError, Res};
use crate::index::{Found, Index, OpType, Written};
use crate::ingest::{Incoming, Processors};
use crate::keys::{self, Access, Keys, Need};
use crate::mapping::Mapping;
use crate::search;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Reported to clients that check it. The API follows Elasticsearch 9.
const ES_VERSION: &str = "9.6.0";
/// Parameters that only shape the request or that can't matter with one shard. Anything else unknown is an error.
const HARMLESS: [&str; 14] = ["pretty", "human", "error_trace", "timeout", "master_timeout", "wait_for_active_shards", "ignore_unavailable", "allow_no_indices", "expand_wildcards", "preference", "request_cache", "search_type", "require_alias", "include_type_name"];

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
}

fn json_body(b: &[u8]) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) { return Ok(json!({})) }
    serde_json::from_slice(b).map_err(|e| EsError::parse(format!("the request body isn't valid JSON: {e}")))
}
fn need_body(b: &[u8]) -> Res<Value> { if b.is_empty() { Err(EsError::parse("request body is required")) } else { json_body(b) } }

fn check_index_name(n: &str) -> Res<()> {
    let bad = n.is_empty() || n.len() > 255 || n.starts_with(['-', '_', '+', '.']) || n.chars().any(|c| c.is_uppercase() || c.is_control() || " \"*\\<|,>/?#:".contains(c));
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

struct Op { action: &'static str, index: String, id: Option<String>, pipeline: Option<String>, body: Value }

/// An index, as far as whoever asks may see it. Everything that reads records goes through this.
struct View { ix: Arc<Index>, only: Option<Value> }
impl View {
    /// A query that finds only what they may see. The filter doesn't change scores.
    fn narrow(&self, query: Option<&Value>) -> Option<Value> {
        let Some(only) = &self.only else { return query.cloned() };
        Some(json!({"bool": {"must": [query.filter(|q| !q.is_null()).cloned().unwrap_or(json!({"match_all": {}}))], "filter": [only]}}))
    }
    fn search(&self, body: &Value) -> Res<Value> {
        if self.only.is_none() { return search::search(&self.ix, body) }
        let mut b = body.clone();
        // Anything but an object is an error either way.
        if let Some(o) = b.as_object_mut() { let q = self.narrow(o.get("query")); o.insert("query".into(), q.unwrap()); }
        search::search(&self.ix, &b)
    }
    fn count(&self, query: Option<&Value>) -> Res<u64> { search::count(&self.ix, self.narrow(query).as_ref()) }
    fn get(&self, id: &str) -> Res<Option<Found>> {
        if self.only.is_none() { return self.ix.get(id) }
        // Read and check it in one search, so it can't change in between.
        self.ix.refresh_record(id)?;
        let mut found = self.search(&json!({"query": {"ids": {"values": [id]}}, "size": 1, "version": true, "seq_no_primary_term": true}))?;
        Ok(found["hits"]["hits"].as_array_mut().and_then(|h| h.pop()).map(|mut h| Found { version: h["_version"].as_u64().unwrap_or(1), seq: h["_seq_no"].as_u64().unwrap_or(0), source: h["_source"].take() }))
    }
}

impl Engine {
    pub fn open(root: PathBuf, locked: bool, processors: Processors) -> Res<Self> {
        std::fs::create_dir_all(&root)?;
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
        Ok(Engine { root, indexes: RwLock::new(indexes), creating: Mutex::new(()), ids: AtomicU64::new(0), seed: Default::default(), keys, locked, processors })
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
        self.indexes.read().unwrap().get(name).cloned().ok_or_else(|| EsError::no_index(name))
    }
    fn create(&self, name: &str, body: &Value) -> Res<Arc<Index>> {
        check_index_name(name)?;
        for k in body.as_object().ok_or_else(|| EsError::parse("the index definition must be a JSON object"))?.keys() { if !["mappings", "settings"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] when creating an index"))) } }
        let mapping = Mapping::create(body.get("mappings"), body.get("settings"))?;
        if let Some(p) = mapping.default_pipeline() { self.processors.check(p)? }
        let _one_at_a_time = self.creating.lock().unwrap();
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
        !self.processors.is_empty() && matches!(method, "PUT" | "POST") && ["/_doc", "/_create", "/_bulk", "/_simulate"].iter().any(|p| path.contains(p))
    }

    pub fn handle(&self, r: &Request) -> Response {
        match self.route(r) {
            Ok(mut resp) => { if r.method == "HEAD" { resp.body = Body::Empty } resp }
            Err(e) => Response { status: e.status, body: if r.method == "HEAD" { Body::Empty } else { Body::Json(e.response()) } },
        }
    }

    fn route(&self, r: &Request) -> Res<Response> {
        let parts = r.path.split('/').filter(|p| !p.is_empty()).map(|p| decode(p, false)).collect::<Res<Vec<_>>>()?;
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let p = Params::parse(&r.query)?;
        let m = r.method.as_str();
        let path = r.path.as_str();
        let who = &r.who;
        match (m, parts.as_slice()) {
            ("GET" | "HEAD", []) => Response::ok(json!({"name": "speir", "cluster_name": "speir", "cluster_uuid": "speir", "version": {"number": ES_VERSION, "build_flavor": "default", "build_type": "docker", "build_hash": env!("CARGO_PKG_VERSION"), "build_date": "2026-12-22T00:00:00Z", "build_snapshot": false, "lucene_version": "10.0.0", "minimum_wire_compatibility_version": "8.19.0", "minimum_index_compatibility_version": "8.0.0"}, "tagline": "You Know, for Search"})),
            ("GET", ["_cluster", "health"]) => { p.check(path, &["wait_for_status", "wait_for_no_relocating_shards", "level"])?; let n = self.each().len(); Response::ok(json!({"cluster_name": "speir", "status": "green", "timed_out": false, "number_of_nodes": 1, "number_of_data_nodes": 1, "active_primary_shards": n, "active_shards": n, "relocating_shards": 0, "initializing_shards": 0, "unassigned_shards": 0, "active_shards_percent_as_number": 100.0})) }
            ("GET", ["_cat", "indices"]) => self.cat(who, &p, path),
            ("GET" | "POST", ["_analyze"]) => self.analyze(None, &json_body(&r.body)?),
            ("GET" | "POST", [i, "_analyze"]) => self.analyze(Some(&*self.index(who, i, Need::Metadata)?), &json_body(&r.body)?),
            ("POST" | "PUT", ["_bulk"]) => self.bulk(who, None, &r.body, &p, path),
            ("POST" | "PUT", [i, "_bulk"]) => self.bulk(who, Some(i), &r.body, &p, path),
            ("GET" | "POST", ["_mget"]) => self.mget(who, None, &need_body(&r.body)?, &p, path),
            ("GET" | "POST", [i, "_mget"]) => self.mget(who, Some(i), &need_body(&r.body)?, &p, path),
            ("GET" | "POST", ["_msearch"]) => self.msearch(who, None, &r.body, &p, path),
            ("GET" | "POST", [i, "_msearch"]) => self.msearch(who, Some(i), &r.body, &p, path),
            ("GET" | "POST", ["_refresh" | "_flush"]) => { p.check(path, &[])?; who.everything("refresh every index at once")?; for i in self.each() { i.refresh()? } Response::ok(json!({"_shards": {"total": 1, "successful": 1, "failed": 0}})) }
            ("GET" | "POST", [i, "_refresh" | "_flush"]) => { p.check(path, &[])?; self.index(who, i, Need::Write).or_else(|_| self.index(who, i, Need::Manage))?.refresh()?; Response::ok(json!({"_shards": {"total": 1, "successful": 1, "failed": 0}})) }
            ("GET" | "POST", ["_search"]) => Err(EsError::unsupported("searching every index at once; use /index/_search")),
            ("GET" | "POST", [i, "_search"]) => {
                p.check(path, &["size", "from", "track_total_hits", "_source"])?;
                let mut b = json_body(&r.body)?;
                if !b.is_object() { return Err(EsError::parse("the search body must be a JSON object")) }
                for k in ["size", "from", "_source"] { if let Some(v) = p.get(k) { b[k] = json!(v) } }
                if let Some(v) = p.get("track_total_hits") { b["track_total_hits"] = json!(v != "false") }
                if b["_source"] == "false" || b["_source"] == "true" { b["_source"] = json!(b["_source"] == "true") }
                Response::ok(self.view(who, i, Need::Read)?.search(&b)?)
            }
            ("GET" | "POST", [i, "_count"]) => {
                p.check(path, &[])?;
                let b = json_body(&r.body)?;
                if let Some(k) = b.as_object().into_iter().flat_map(|o| o.keys()).find(|k| *k != "query") { return Err(EsError::parse(format!("request does not support [{k}]"))) }
                Response::ok(json!({"count": self.view(who, i, Need::Read)?.count(b.get("query"))?, "_shards": {"total": 1, "successful": 1, "skipped": 0, "failed": 0}}))
            }
            ("POST", [i, "_delete_by_query"]) => self.delete_by_query(&*{ self.index(who, i, Need::Write)?; self.index(who, i, Need::Read)? }, &need_body(&r.body)?, &p, path),
            ("GET" | "HEAD", [i, "_mapping"]) => { p.check(path, &[])?; let ix = self.index(who, i, Need::Metadata)?; Response::ok(json!({ix.name.clone(): {"mappings": ix.mapping().json}})) }
            ("PUT" | "POST", [i, "_mapping"]) => { p.check(path, &[])?; self.index(who, i, Need::Manage)?.put_mapping(&need_body(&r.body)?)?; Response::ok(json!({"acknowledged": true})) }
            ("GET", [i, "_settings"]) => { p.check(path, &[])?; let ix = self.index(who, i, Need::Metadata)?; Response::ok(json!({ix.name.clone(): {"settings": settings(&ix)}})) }
            ("PUT", [i, "_settings"]) => {
                p.check(path, &[])?;
                let ix = self.index(who, i, Need::Manage)?;
                let body = need_body(&r.body)?;
                let new = crate::mapping::normalise_settings(Some(body.get("settings").unwrap_or(&body)))?;
                // The first two do nothing here, as when creating an index.
                if let Some((k, _)) = new.as_object().into_iter().flatten().find(|(k, _)| !["refresh_interval", "number_of_replicas", "default_pipeline"].contains(&k.as_str())) { return Err(EsError::bad(format!("Can't update non dynamic settings [[index.{k}]] for open indices [[{i}]]"))) }
                if let Some(n) = new["default_pipeline"].as_str().filter(|n| *n != "_none") { self.processors.check(n)? }
                ix.put_settings(&new)?;
                Response::ok(json!({"acknowledged": true}))
            }
            (_, [i, "_doc" | "_create", id]) => self.document(m, i, Some(id), parts[1] == "_create", r, &p),
            ("POST", [i, "_doc"]) => self.document(m, i, None, false, r, &p),
            ("GET", [i, "_source", id]) => { p.check(path, &["_source", "_source_includes", "_source_excludes", "realtime"])?; let f = source_params(&p)?; match self.view(who, i, Need::Read)?.get(id)? { Some(d) => Response::ok(f.apply(d.source).unwrap_or(json!({}))), None => Err(EsError::new(404, "resource_not_found_exception", format!("Document not found [{i}]/[{id}]"))) } }
            ("POST", [i, "_update", id]) => {
                p.check(path, &["refresh", "retry_on_conflict"])?;
                let ix = self.index_for_writing(who, i)?;
                let mut w = ix.begin()?;
                let done = w.update(id, &need_body(&r.body)?)?;
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), written(i, &done, &p))
            }
            (_, ["_security", rest @ ..]) => self.security(m, rest, r, &p, path),
            (_, ["_ingest", "pipeline", rest @ ..]) => self.pipelines(m, rest, r, &p, path),
            ("HEAD", [i]) if !i.starts_with('_') => match self.index(who, i, Need::Metadata) { Err(e) if e.status != 404 => Err(e), found => Response::head(found.is_ok()) },
            ("GET", [i]) if !i.starts_with('_') => { p.check(path, &[])?; let ix = self.index(who, i, Need::Metadata)?; Response::ok(json!({ix.name.clone(): {"aliases": {}, "mappings": ix.mapping().json, "settings": settings(&ix)}})) }
            ("PUT", [i]) if !i.starts_with('_') => { p.check(path, &[])?; who.to(i, Need::Create)?; self.create(i, &json_body(&r.body)?)?; Response::ok(json!({"acknowledged": true, "shards_acknowledged": true, "index": i})) }
            ("DELETE", [i]) if !i.starts_with('_') => {
                p.check(path, &[])?;
                let _one_at_a_time = self.creating.lock().unwrap();
                self.index(who, i, Need::Manage)?.delete()?;
                self.indexes.write().unwrap().remove(*i);
                Response::ok(json!({"acknowledged": true}))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    fn document(&self, m: &str, i: &str, id: Option<&str>, create: bool, r: &Request, p: &Params) -> Res<Response> {
        match m {
            "PUT" | "POST" => {
                p.check(&r.path, &["refresh", "op_type", "pipeline"])?;
                let op = match p.get("op_type") { _ if create => OpType::Create, Some("create") => OpType::Create, None | Some("index") => OpType::Index, Some(x) => return Err(EsError::bad(format!("opType must be 'create' or 'index', found: [{x}]"))) };
                let refresh = p.refresh()?;
                let mut body = need_body(&r.body)?;
                let ix = self.index_for_writing(&r.who, i)?;
                let id = id.map_or_else(|| self.new_id(), str::to_string);
                if let Some(name) = pipeline(p.get("pipeline"), &ix) { body = self.processors.run(&name, &[Incoming { index: i, id: &id, source: &body }]).remove(0)? }
                let mut w = ix.begin()?;
                let done = w.put(&id, &body, op)?;
                w.finish(refresh)?;
                Response::with(write_status(&done), written(i, &done, &p))
            }
            "GET" | "HEAD" if !create => {
                p.check(&r.path, &["_source", "_source_includes", "_source_excludes", "realtime", "refresh"])?;
                let (f, id) = (source_params(p)?, id.unwrap());
                let doc = self.view(&r.who, i, Need::Read)?.get(id)?;
                Response::with(if doc.is_some() { 200 } else { 404 }, found(i, id, doc, &f))
            }
            "DELETE" if !create => {
                p.check(&r.path, &["refresh"])?;
                let ix = self.index(&r.who, i, Need::Write)?;
                let mut w = ix.begin()?;
                let done = w.delete(id.unwrap())?;
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), written(i, &done, &p))
            }
            _ => Err(EsError::unsupported(format!("{m} {}", r.path))),
        }
    }

    fn bulk(&self, who: &Access, default: Option<&str>, body: &[u8], p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["refresh", "pipeline"])?;
        let (refresh, started) = (p.refresh()?, std::time::Instant::now());
        // Read the whole request before changing anything, so a malformed one does nothing.
        let mut ops = vec![];
        let mut lines = body.split(|b| *b == b'\n').enumerate().filter(|(_, l)| !l.iter().all(u8::is_ascii_whitespace));
        while let Some((n, line)) = lines.next() {
            let bad = |why: &str| EsError::bad(format!("Malformed action/metadata line [{}]: {why}", n + 1));
            let head: Value = serde_json::from_slice(line).map_err(|e| bad(&e.to_string()))?;
            let Some((action, meta)) = head.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()) else { return Err(bad("expected one of index, create, update, delete")) };
            let action = match action.as_str() { "index" => "index", "create" => "create", "update" => "update", "delete" => "delete", x => return Err(bad(&format!("unknown action [{x}]"))) };
            for k in meta.as_object().ok_or_else(|| bad("expected an object"))?.keys() { if !["_index", "_id", "retry_on_conflict", "require_alias", "pipeline"].contains(&k.as_str()) { return Err(bad(&format!("Speir doesn't support [{k}]"))) } }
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
            ops.push(Op { action, index, id, pipeline, body });
        }
        if ops.is_empty() { return Err(EsError::parse("request body is required")) }
        // Each index's writes happen in order under one lock and are made durable together.
        let mut by_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (n, op) in ops.iter().enumerate() { by_index.entry(op.index.clone()).or_default().push(n) }
        let mut items = vec![Value::Null; ops.len()];
        let mut errors = false;
        for (name, which) in &by_index {
            let only_deletes = which.iter().all(|n| ops[*n].action == "delete");
            let ix = if only_deletes { self.index(who, name, Need::Write) } else { self.index_for_writing(who, name) };
            // Before taking the index's write lock: a processor can be slow.
            let refused = ix.as_ref().map(|ix| self.process(ix, &mut ops, which)).unwrap_or_default();
            let mut item = |n: usize, r: Res<Written>| {
                let op = &ops[n];
                let mut v = match &r { Ok(w) => written(name, w, p), Err(e) => { errors = true; json!({"_index": name, "_id": op.id, "error": e.body()}) } };
                v["status"] = json!(match &r { Ok(w) => write_status(w), Err(e) => e.status });
                items[n] = json!({op.action: v});
            };
            let ix = match ix { Ok(ix) => ix, Err(e) => { for n in which { item(*n, Err(e.clone())) } continue } };
            let mut w = ix.begin()?;
            for n in which {
                let op = &ops[*n];
                if let Some(e) = refused.get(n) { item(*n, Err(e.clone())); continue }
                let id = op.id.as_deref().expect("every operation has an id by now");
                item(*n, match op.action { "delete" => w.delete(id), "update" => w.update(id, &op.body), "create" => w.put(id, &op.body, OpType::Create), _ => w.put(id, &op.body, OpType::Index) });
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
                Response::ok(self.keys.create(&need_body(&r.body)?, |index, q| self.find(index).and_then(|ix| search::count(&ix, Some(q))).map(|_| ()), &names)?)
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

    fn mget(&self, who: &Access, default: Option<&str>, body: &Value, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["_source", "_source_includes", "_source_excludes", "realtime"])?;
        let common = source_params(p)?;
        let list: Vec<Value> = match (body["ids"].as_array(), body["docs"].as_array()) { (Some(ids), None) => ids.iter().map(|i| json!({"_id": i})).collect(), (None, Some(d)) => d.clone(), (None, None) => vec![], _ => return Err(EsError::parse("[_mget] needs either [ids] or [docs]")) };
        if list.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no documents to get;")) }
        let mut docs = vec![];
        for d in list {
            if let Some(k) = d.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["_index", "_id", "_source"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [_mget]"))) }
            let index = d["_index"].as_str().or(default).ok_or_else(|| EsError::bad("index is missing"))?;
            let id = d["_id"].as_str().map(str::to_string).or_else(|| d["_id"].as_i64().map(|n| n.to_string())).ok_or_else(|| EsError::bad("id is missing"))?;
            let own = d.get("_source").map(|s| search::SourceFilter::parse(Some(s))).transpose()?;
            docs.push(match self.view(who, index, Need::Read).and_then(|v| v.get(&id)) { Ok(doc) => found(index, &id, doc, own.as_ref().unwrap_or(&common)), Err(e) => json!({"_index": index, "_id": id, "error": e.body()}) });
        }
        Response::ok(json!({"docs": docs}))
    }

    fn msearch(&self, who: &Access, default: Option<&str>, body: &[u8], p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["max_concurrent_searches"])?;
        let lines: Vec<&[u8]> = body.split(|b| *b == b'\n').collect();
        let lines = lines.strip_suffix(&[&b""[..]]).unwrap_or(&lines);
        if lines.is_empty() || !lines.len().is_multiple_of(2) { return Err(EsError::parse("[_msearch] needs a header line and a body line for each search")) }
        let started = std::time::Instant::now();
        let responses: Vec<Value> = lines.chunks(2).map(|c| {
            let run = || -> Res<Value> {
                let head = json_body(c[0])?;
                for k in head.as_object().into_iter().flat_map(|o| o.keys()) { if k != "index" && !HARMLESS.contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in an [_msearch] header"))) } }
                let name = match &head["index"] { Value::String(s) => Some(s.as_str()), Value::Array(a) if a.len() == 1 => a[0].as_str(), Value::Null => default, _ => return Err(EsError::unsupported("several indexes in one search")) };
                let mut r = self.view(who, name.ok_or_else(|| EsError::bad("index is missing"))?, Need::Read)?.search(&json_body(c[1])?)?;
                r["status"] = json!(200);
                Ok(r)
            };
            // One malformed search fails the whole request; one that can't run only fails itself.
            run().or_else(|e| if e.kind == "parsing_exception" { Err(e) } else { Ok(e.response()) })
        }).collect::<Res<_>>()?;
        Response::ok(json!({"took": started.elapsed().as_millis() as u64, "responses": responses}))
    }

    fn delete_by_query(&self, ix: &Index, body: &Value, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["refresh", "conflicts", "wait_for_completion"])?;
        if p.get("wait_for_completion") == Some("false") { return Err(EsError::unsupported("[wait_for_completion=false]")) }
        if let Some(k) = body.as_object().into_iter().flat_map(|o| o.keys()).find(|k| *k != "query") { return Err(EsError::unsupported(format!("[{k}] in [_delete_by_query]"))) }
        let query = body.get("query").ok_or_else(|| EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: query is missing;"))?;
        let started = std::time::Instant::now();
        let ids = search::ids(ix, query)?;
        let mut w = ix.begin()?;
        let mut deleted = 0;
        for id in &ids { deleted += (w.delete(id)?.result == "deleted") as u64 }
        w.finish(p.refresh()?)?;
        Response::ok(json!({"took": started.elapsed().as_millis() as u64, "timed_out": false, "total": ids.len(), "deleted": deleted, "batches": 1, "version_conflicts": 0, "noops": 0, "retries": {"bulk": 0, "search": 0}, "throttled_millis": 0, "requests_per_second": -1.0, "throttled_until_millis": 0, "failures": []}))
    }

    fn analyze(&self, ix: Option<&Index>, b: &Value) -> Res<Response> {
        if let Some(k) = b.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["analyzer", "text", "field"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [_analyze]"))) }
        let mapping = ix.map(|i| i.mapping());
        let of_field = b["field"].as_str().and_then(|f| match &mapping.as_ref()?.field(f)?.ty { crate::mapping::Type::Text { analyzer, .. } => Some(analyzer.clone()), _ => Some("keyword".into()) });
        let name = b["analyzer"].as_str().map(str::to_string).or(of_field).unwrap_or_else(|| "standard".into());
        let analyzer = match &mapping { Some(m) => m.analyzers.get(&name), None => crate::analysis::Analyzers::from_settings(None)?.get(&name) }.map_err(|e| EsError::bad(e.reason))?;
        let texts = match &b["text"] { Value::String(s) => vec![s.as_str()], Value::Array(a) => a.iter().filter_map(Value::as_str).collect(), _ => return Err(EsError::bad("[text] is missing")) };
        let tokens: Vec<Value> = texts.iter().flat_map(|text| {
            // Offsets count UTF-16 units, as Java and JavaScript strings do.
            let units = |to: usize| text[..to].encode_utf16().count();
            crate::analysis::tokens(&analyzer, text).into_iter().map(move |t| json!({"token": t.text, "start_offset": units(t.offset_from), "end_offset": units(t.offset_to), "type": "<ALPHANUM>", "position": t.position}))
        }).collect();
        Response::ok(json!({"tokens": tokens}))
    }

    fn cat(&self, who: &Access, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["format", "v", "bytes", "s", "h"])?;
        for k in ["s", "h"] { if p.get(k).is_some() { return Err(EsError::unsupported(format!("[{k}] in [_cat/indices]"))) } }
        let rows: Vec<Map<String, Value>> = self.each().iter().filter(|i| who.to(&i.name, Need::Monitor).is_ok()).map(|i| {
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

fn settings(ix: &Index) -> Value {
    // As they were sent, also the ones that do nothing here.
    let mut s = json!({"number_of_shards": "1", "number_of_replicas": "0", "uuid": ix.uuid, "provided_name": ix.name});
    for (k, v) in ix.mapping().settings.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) { s[k] = if v.is_object() || v.is_string() { v.clone() } else { json!(v.to_string()) } }
    json!({"index": s})
}
/// The processor for a record: the one the request names, or else the index's own. `_none` is none.
fn pipeline(asked: Option<&str>, ix: &Index) -> Option<String> {
    match asked { Some("_none") => None, Some(p) => Some(p.into()), None => ix.mapping().default_pipeline().map(str::to_string) }
}
fn source_params(p: &Params) -> Res<search::SourceFilter> {
    let v = match (p.get("_source"), p.get("_source_includes"), p.get("_source_excludes")) { (Some("false"), ..) => json!(false), (None | Some("true" | ""), None, None) => json!(true), (s, i, e) => json!({"includes": i.or(s.filter(|s| *s != "true")), "excludes": e}) };
    search::SourceFilter::parse(Some(&v))
}
fn found(index: &str, id: &str, doc: Option<crate::index::Found>, f: &search::SourceFilter) -> Value {
    match doc {
        None => json!({"_index": index, "_id": id, "found": false}),
        Some(d) => { let mut v = json!({"_index": index, "_id": id, "_version": d.version, "_seq_no": d.seq, "_primary_term": 1, "found": true}); if let Some(s) = f.apply(d.source) { v["_source"] = s } v }
    }
}
