//! The HTTP API: routes, parameters and response shapes.
use crate::analysis::Analyzers;
use crate::contexts::{self, Contexts, Scroll, invalid};
use crate::error::{EsError, Res};
use crate::fields::{About, Fetch};
use crate::filter::FilterPath;
use crate::json;
use crate::index::{Found, How, Index, OpType, Write_, Written, conflict};
use crate::info;
use crate::ingest::Processors;
use crate::keys::{self, Access, Keys, Need};
use crate::mapping::Mapping;
use crate::painless::limits::Until;
use crate::search::{self, Frozen, Page, Paging};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

pub mod backup;
pub mod cluster;
mod ingest;
mod jobs;
mod names;
mod scripts;
mod synonyms;
mod templates;

use ingest::{Coming, dropped};
use names::{Names, Options};

/// Reported to clients that check it. The API follows Elasticsearch 9.
const ES_VERSION: &str = "9.6.0";
/// Parameters that only shape the request or that can't matter with one shard. Anything else unknown is an error.
const HARMLESS: [&str; 19] = ["pretty", "human", "error_trace", "timeout", "master_timeout", "wait_for_active_shards", "ignore_unavailable", "allow_no_indices", "expand_wildcards", "preference", "request_cache", "search_type", "include_type_name", "filter_path", "ignore_throttled", "max_concurrent_shard_requests", "pre_filter_shard_size", "allow_partial_search_results", "ccs_minimize_roundtrips"];
/// Parameters that say which records, in Lucene's query language.
const QUERY: [&str; 6] = ["q", "df", "analyzer", "analyze_wildcard", "lenient", "default_operator"];
/// Parameters that say what to return of a record.
const SOURCE: [&str; 5] = ["_source", "_source_includes", "_source_excludes", "_source_exclude_vectors", "stored_fields"];
const FLAGS: [&str; 5] = ["explain", "version", "seq_no_primary_term", "track_scores", "include_named_queries_score"];

pub struct Engine {
    root: PathBuf,
    names: RwLock<Arc<Names>>,
    templates: RwLock<templates::Templates>,
    cluster: RwLock<cluster::Settings>,
    /// Locked by whatever changes which indexes, aliases, templates and synonym sets there are.
    creating: Mutex<()>,
    /// The aliases as they are on disk.
    saved: Mutex<Value>,
    ids: AtomicU64,
    seed: std::hash::RandomState,
    pub keys: Keys,
    /// Without a password everybody may do everything, so keys would promise something they can't keep.
    pub locked: bool,
    pub processors: Processors,
    contexts: Contexts,
    tasks: jobs::Tasks,
    /// An empty index, once there has been a search that reached none.
    nothing: Mutex<Option<Frozen>>,
}

pub struct Request { pub method: String, pub path: String, pub query: String, pub body: Vec<u8>, pub who: Access }
pub struct Response { pub status: u16, pub body: Body }
pub enum Body { Json(Value), Text(String), Backup(backup::Backup), Empty }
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
        if self.get("realtime") == Some("false") { return Err(EsError::unsupported("[realtime=false]: a record is always read as it was last saved")) }
        for k in ["timeout", "master_timeout"] { if let Some(t) = self.get(k) { contexts::time(k, t)?; } }
        match self.0.keys().find(|k| !allowed.contains(&k.as_str()) && !HARMLESS.contains(&k.as_str())) { Some(k) => Err(EsError::bad(format!("request [{path}] contains a parameter Speir doesn't support: [{k}]"))), None => Ok(()) }
    }
    fn get(&self, k: &str) -> Option<&str> { self.0.get(k).map(String::as_str) }
    fn refresh(&self) -> Res<bool> { match self.get("refresh") { None | Some("false") => Ok(false), Some("" | "true" | "wait_for") => Ok(true), Some(x) => Err(EsError::bad(format!("Unknown value for refresh: [{x}]."))) } }
    fn forced(&self) -> bool { matches!(self.get("refresh"), Some("" | "true")) }
    fn flag(&self, k: &str) -> Res<bool> { match self.get(k) { None | Some("false") => Ok(false), Some("" | "true") => Ok(true), Some(v) => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))) } }
    fn list(&self, k: &str) -> Vec<&str> { self.get(k).into_iter().flat_map(|v| v.split(',')).filter(|v| !v.is_empty()).collect() }
    fn number(&self, k: &str) -> Res<Option<u64>> { if let Some(v) = self.get(k).filter(|v| v.parse::<i64>().is_ok_and(|n| n < 0)) { return Err(if k == "from" { EsError::bad(format!("[from] parameter cannot be negative but was [{v}]")) } else {EsError::bad(format!("[{k}] parameter cannot be negative, found [{v}]")) }) } self.get(k).map(|v| v.parse().map_err(|_| EsError::bad(format!("Failed to parse int parameter [{k}] with value [{v}]")))).transpose() }
    fn how<'a>(&'a self, to: &'a Target) -> Res<How<'a>> { Ok(How { routing: to.routed(self.get("routing"))?, if_seq: if_seq(self.number("if_seq_no")?, self.number("if_primary_term")?)?, version: None }) }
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
        let vectors = self.get("_source_exclude_vectors").map(|v| if v.is_empty() { "true" } else { v });
        let with = |mut o: Value| { if let Some(v) = vectors { o["exclude_vectors"] = json!(v) } Some(o) };
        match (s, self.get("_source_includes"), self.get("_source_excludes")) { (None, None, None) if vectors.is_none() => None, (Some("false"), ..) => Some(json!(false)), (Some("true" | ""), None, None) if vectors.is_none() => Some(json!(true)), (_, i, e) => with(json!({"includes": i.or(s.filter(|s| !["true", ""].contains(s))), "excludes": e})) }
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
    fn search_type(&self, b: &Value) -> Res<()> {
        let Some(t) = self.get("search_type") else { return Ok(()) };
        if !["query_then_fetch", "dfs_query_then_fetch"].contains(&t) { return Err(EsError::bad(format!("No search type for [{t}]"))) }
        if b.get("knn").is_some_and(|k| !k.is_null()) { return Err(EsError::bad("cannot set [search_type] when using [knn] search, since the search type is determined automatically")) }
        Ok(())
    }
}

fn json_body(b: &[u8]) -> Res<Value> {
    if b.iter().all(u8::is_ascii_whitespace) { return Ok(json!({})) }
    json::read(b).map_err(|e| EsError::parse(format!("the request body isn't valid JSON: {e}")))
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
    if w.result == "nothing" { return json!({"_index": index, "_id": w.id, "_version": -1, "result": "noop", "_shards": {"total": 0, "successful": 0, "failed": 0}, "_seq_no": -2, "_primary_term": 0, "get": {"found": false}}) }
    let mut v = json!({"_index": index, "_id": w.id, "_version": w.version, "result": w.result, "_shards": {"total": 1, "successful": if w.result == "noop" { 0 } else { 1 }, "failed": 0}, "_seq_no": w.seq, "_primary_term": 1});
    if p.forced() { v["forced_refresh"] = json!(true) }
    v
}
fn write_status(w: &Written) -> u16 { match w.result { "created" => 201, "not_found" => 404, _ => 200 } }

struct Op { action: &'static str, index: String, need_alias: bool, id: Option<String>, pipeline: Option<String>, routing: Option<String>, if_seq: Option<(u64, u64)>, version: Option<(u64, bool)>, shown: Option<Shown>, body: Value }

/// `if_seq_no` and `if_primary_term` go together.
fn if_seq(seq: Option<u64>, term: Option<u64>) -> Res<Option<(u64, u64)>> {
    let bad = |why: String| Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {why};")));
    match (seq, term) { (None, None) => Ok(None), (Some(s), Some(t)) => Ok(Some((s, t))), (Some(_), None) => bad("ifSeqNo is set, but primary term is [0]".into()), (None, Some(t)) => bad(format!("ifSeqNo is unassigned, but primary term is [{t}]")) }
}

/// `version` and `version_type`, as they're sent.
#[derive(Default)]
struct Versioned { at: Option<i64>, kind: Option<bool> }
impl Versioned {
    const NAMES: [&str; 2] = ["version", "version_type"];
    fn new(at: Option<i64>, kind: Option<&str>) -> Res<Self> { Ok(Versioned { at, kind: match kind { None | Some("internal") => None, Some("external" | "external_gt") => Some(false), Some("external_gte") => Some(true), Some(k) => return Err(EsError::bad(format!("No version type match [{k}]"))) } }) }
    fn of(p: &Params) -> Res<Self> { Self::new(p.get("version").map(|v| v.parse().map_err(|_| EsError::bad(format!("Failed to parse long parameter [version] with value [{v}]")))).transpose()?, p.get("version_type")) }
    fn read(v: &Value) -> Res<Self> {
        let at = match &v["version"] { Value::Null => None, n => Some(n.as_i64().or_else(|| n.as_str()?.parse().ok()).ok_or_else(|| EsError::bad(format!("[version] must be a whole number, got [{n}]")))?) };
        Self::new(at, match &v["version_type"] { Value::Null => None, k => Some(k.as_str().ok_or_else(|| EsError::bad("[version_type] must be text"))?) })
    }
    fn illegal(&self) -> Option<String> { let at = self.at.unwrap_or(-3); (at < if self.kind.is_some() { 0 } else { 1 } && (at != -3 || self.kind.is_some())).then(|| format!("illegal version value [{at}] for version type [{}]", match self.kind { None => "INTERNAL", Some(false) => "EXTERNAL", Some(true) => "EXTERNAL_GTE" })) }
    /// What it means for a write. `cas`: whether it has [if_seq_no] as well.
    fn write(&self, create: bool, cas: bool) -> Res<Option<(u64, bool)>> {
        if create {
            if self.kind.is_some() { invalid(&["create operations only support internal versioning. use index instead".into()])? }
            if self.at.is_some() { invalid(&["create operations do not support explicit versions. use index instead".into()])? }
            return Ok(None)
        }
        let mut wrong: Vec<String> = self.illegal().into_iter().collect();
        if self.kind.is_none() && self.at.is_some() { wrong.push("internal versioning can not be used for optimistic concurrency control. Please use `if_seq_no` and `if_primary_term` instead".into()) }
        if cas && (self.kind.is_some() || self.at.is_some()) { wrong.push("compare and write operations can not use versioning".into()) }
        invalid(&wrong)?;
        Ok(self.kind.map(|same| (self.at.unwrap_or(0) as u64, same)))
    }
    /// A record that's read has to have this version.
    fn check(&self, index: &str, id: &str, found: Option<&Found>) -> Res<()> {
        invalid(&self.at.and_then(|_| self.illegal()).into_iter().collect::<Vec<_>>())?;
        match (self.at, found) { (Some(v), Some(d)) if d.version as i64 != v => Err(conflict(index, format!("[{id}]: version conflict, current version [{}] is different than the one provided [{v}]", d.version))), _ => Ok(()) }
    }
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
    /// For the answer to an update, which has the vectors whatever is asked, if it has the record at all.
    fn updated(source: &Value) -> Res<Option<Self>> {
        let mut s = Shown::parse(Some(source), None)?;
        (s.source.vectors, s.source.read) = (Some(true), true);
        Ok(Some(s).filter(|s| !s.source.off))
    }
    fn show(&self, index: &str, id: &str, doc: Option<Found>, m: &Mapping) -> Res<Value> {
        let Some(d) = doc else { return Ok(json!({"_index": index, "_id": id, "found": false})) };
        let mut v = json!({"_index": index, "_id": id, "_version": d.version, "_seq_no": d.seq, "_primary_term": 1});
        if let Some(r) = &d.routing { v["_routing"] = json!(r) }
        v["found"] = json!(true);
        self.fetch.add(m, &About { index, id, version: d.version, seq: d.seq, routing: d.routing.as_deref(), ignored: &[], made: None }, d.whole.as_ref().unwrap_or(&d.source), &d.source, None, &mut v)?;
        if m.keeps_none() { return Ok(v) }
        if let Some(s) = self.source.show(d.source, m, &|_| false) { v["_source"] = s }
        Ok(v)
    }
    /// What's there after an update, in the answer to that.
    fn after(&self, id: &str, done: &Written, w: &Write_, m: &Mapping) -> Res<Value> { if done.result == "deleted" { return Ok(json!({"_seq_no": done.seq, "_primary_term": 1, "found": true})) } let mut v = self.embed(id, w.get(id)?, m)?; if done.result == "nothing" { v = json!({"found": false}) } Ok(v) }
    /// The same, inside the answer to something else.
    fn embed(&self, id: &str, doc: Option<Found>, m: &Mapping) -> Res<Value> {
        let mut v = self.show("", id, doc, m)?;
        for k in ["_index", "_id", "_version", "_routing"] { v.as_object_mut().unwrap().shift_remove(k); }
        Ok(v)
    }
}

/// An index, as far as whoever asks may see it. Everything that reads records goes through this.
struct View { ix: Arc<Index>, only: Option<Value>, filter: Option<Value> }
impl View {
    /// By its id a record is found whatever the filter of an alias says.
    fn get(&self, id: &str, routing: Option<&str>) -> Res<Option<Found>> { search::record(&self.ix, id, routing, self.only.as_ref()) }
    fn frozen(self) -> Res<Frozen> { Frozen::new(self.ix, self.only, self.filter) }
}
fn frozen(views: Vec<View>) -> Res<Vec<Frozen>> { views.into_iter().map(View::frozen).collect() }

/// Where a write goes, and the routing that the alias it came through has.
struct Target { ix: Arc<Index>, alias: String, routing: Option<String> }
impl Target { fn routed<'a>(&'a self, given: Option<&'a str>) -> Res<Option<&'a str>> { routed(&self.alias, self.routing.as_deref(), given) } }
fn routed<'a>(alias: &str, own: Option<&'a str>, given: Option<&'a str>) -> Res<Option<&'a str>> {
    match (own, given) { (Some(o), Some(g)) if o != g => Err(EsError::bad(format!("Alias [{alias}] has index routing associated with it [{o}], and was provided with routing value [{g}], rejecting operation"))), _ => Ok(own.or(given)) }
}

/// Requests that are about every index when they don't name any.
const EVERYWHERE: [&str; 11] = ["_forcemerge", "_search", "_count", "_mapping", "_settings", "_stats", "_refresh", "_flush", "_field_caps", "_validate", "_msearch"];

impl Engine {
    pub fn open(root: PathBuf, locked: bool, processors: Processors) -> Res<Self> {
        std::fs::create_dir_all(&root)?;
        synonyms::load(&root)?;
        crate::scripts::stored::load(&root)?;
        crate::ingest::pipelines::load(&root)?;
        let mut names = Names::default();
        for e in std::fs::read_dir(&root)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(".new-") || name.starts_with(".deleted-") || name.starts_with(backup::FOLDER) { std::fs::remove_dir_all(e.path())?; continue }
            if !e.path().join("meta.json").exists() { continue }
            names.indexes.insert(name.clone(), Arc::new(Index::open(&root, &name)?));
        }
        let keys = Keys::open(root.join("_keys.json"))?;
        if !locked && !keys.is_empty() { return Err(EsError::internal("there are API keys, but SPEIR_PASSWORD isn't set. Without it anyone could read everything the keys protect. Set it, or delete _keys.json")) }
        let templates = RwLock::new(templates::Templates::load(&root)?);
        let cluster = RwLock::new(cluster::Settings::load(&root)?);
        let engine = Engine { root, cluster, names: RwLock::new(Arc::new(names)), templates, creating: Mutex::new(()), saved: Mutex::default(), ids: AtomicU64::new(0), seed: Default::default(), keys, locked, processors, contexts: Contexts::default(), tasks: jobs::Tasks::default(), nothing: Mutex::default() };
        engine.load_aliases()?;
        Ok(engine)
    }
    /// Runs every second.
    pub fn tick(&self) {
        for i in self.each() { if let Err(e) = i.tick() { eprintln!("[{}] {}", i.name, e.reason) } }
        self.contexts.tick();
    }
    pub fn each(&self) -> Vec<Arc<Index>> { self.names().indexes.values().cloned().collect() }

    fn new_id(&self) -> String { self.unique(15) }
    /// The same for an index. Those have 22 letters.
    fn new_uuid(&self) -> String { self.unique(16) }
    fn unique(&self, bytes: usize) -> String {
        use base64::Engine as _;
        let now = chrono::Utc::now().timestamp_micros() as u64;
        let mut h = self.seed.build_hasher();
        h.write_u64(now);
        h.write_u64(self.ids.fetch_add(1, Ordering::Relaxed));
        let bytes: Vec<u8> = now.to_be_bytes()[1..].iter().copied().chain(h.finish().to_be_bytes()).chain([h.finish().count_ones() as u8]).take(bytes).collect();
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    /// Whether a request may have to wait for a processor.
    pub fn may_process(&self, method: &str, path: &str) -> bool {
        !self.processors.is_empty() && matches!(method, "PUT" | "POST") && ["/_doc", "/_create", "/_bulk", "/_simulate", "/_update", "/_reindex"].iter().any(|p| path.contains(p))
    }

    pub fn handle(self: &Arc<Self>, r: &Request) -> Response {
        let done = self.route(r);
        // Whatever went wrong in a script about words where nobody asked.
        match crate::analysis::scripted::wrong().and(done) {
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
        let mut parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let nowhere = parts.first().is_some_and(|p| EVERYWHERE.contains(p));
        if nowhere && parts.get(1) != Some(&"scroll") { parts.insert(0, "_all") }
        let p = Params::parse(&r.query)?;
        let m = r.method.as_str();
        let path = r.path.as_str();
        let who = &r.who;
        match (m, parts.as_slice()) {
            ("GET" | "HEAD", []) => Response::ok(json!({"name": "speir", "cluster_name": "speir", "cluster_uuid": "speir", "version": {"number": ES_VERSION, "build_flavor": "default", "build_type": "docker", "build_hash": env!("CARGO_PKG_VERSION"), "build_date": "2026-12-22T00:00:00Z", "build_snapshot": false, "lucene_version": "10.0.0", "minimum_wire_compatibility_version": "8.19.0", "minimum_index_compatibility_version": "8.0.0"}, "tagline": "You Know, for Search"})),
            ("GET" | "HEAD", ["_cluster", "health", rest @ ..]) if rest.len() < 2 => self.health(who, rest.first().copied().unwrap_or("_all"), &p, path),
            ("GET" | "PUT", ["_cluster", "settings"]) => self.cluster_settings(m, r, &p, path),
            ("GET", ["_backup"]) => { p.check(path, &[])?; who.everything("make a backup")?; Ok(Response { status: 200, body: Body::Backup(self.backup()?) }) }
            ("GET", ["_cat", what, rest @ ..]) if rest.len() < 2 => self.cat(who, what, rest.first().copied(), &p, path),
            ("GET" | "POST", ["_analyze"]) => self.analyze(None, &json_body(&r.body)?),
            ("GET" | "POST", [i, "_analyze"]) => self.analyze(Some(&*self.one(who, i, Need::Metadata)?.0.ix), &json_body(&r.body)?),
            ("POST" | "PUT", ["_bulk"]) => self.bulk(who, None, &r.body, &p, path),
            ("POST" | "PUT", [i, "_bulk"]) => self.bulk(who, Some(i), &r.body, &p, path),
            ("GET" | "POST", ["_mget"]) => self.mget(who, None, &need_body(&r.body)?, &p, path),
            ("GET" | "POST", [i, "_mget"]) => self.mget(who, Some(i), &need_body(&r.body)?, &p, path),
            ("GET" | "POST", [i, "_msearch"]) => self.msearch(who, i, &r.body, &p, path, false),
            ("GET" | "POST", [i, "_msearch", "template"]) => self.msearch(who, i, &r.body, &p, path, true),
            ("GET" | "POST", ["_render", "template", id @ ..]) if id.len() < 2 => { p.check(path, &[])?; self.render(r, id.first().copied()) }
            ("GET" | "POST", [i, "_refresh" | "_flush"]) => {
                p.check(path, &["force", "wait_if_ongoing"])?;
                let of = self.reach(i, Options::new(&p)?, &|n| who.to(n, Need::Write).or_else(|_| who.to(n, Need::Manage)))?;
                for v in &of { v.ix.refresh()? }
                Response::ok(json!({"_shards": {"total": of.len(), "successful": of.len(), "failed": 0}}))
            }
            ("POST", [i, "_forcemerge"]) => {
                p.check(path, &["max_num_segments", "only_expunge_deletes", "flush", "wait_for_completion"])?;
                if !r.body.is_empty() { return Err(EsError::bad(format!("request [POST {path}] does not support having a body"))) }
                let (most, only) = (p.get("max_num_segments").map(|n| n.parse::<i32>().map_err(|_| EsError::bad(format!("Failed to parse int parameter [max_num_segments] with value [{n}]")))).transpose()?.unwrap_or(-1), p.flag("only_expunge_deletes")?);
                p.flag("flush")?;
                if p.get("wait_for_completion").is_some() && !p.flag("wait_for_completion")? { return Err(EsError::unsupported("[wait_for_completion=false] in [_forcemerge]")) }
                if only && most != -1 { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: cannot set only_expunge_deletes and max_num_segments at the same time, those two parameters are mutually exclusive;")) }
                let of = self.reach(i, Options::new(&p)?, &|n| who.to(n, Need::Manage))?;
                // Without a number, Elasticsearch does what it would do anyway, and that goes on all the time.
                if only || most > 0 { for v in &of { v.ix.merge(most.max(0) as usize, only)? } }
                Response::ok(json!({"_shards": {"total": of.len(), "successful": of.len(), "failed": 0}}))
            }
            ("GET" | "POST", [i, "_search", template @ ..]) if template.is_empty() || template == ["template"] => {
                p.check(path, &[&QUERY[..], &SOURCE, &FLAGS, &["size", "from", "terminate_after", "track_total_hits", "docvalue_fields", "sort", "stats", "routing", "rest_total_hits_as_int", "typed_keys", "scroll"]].concat())?;
                if !template.is_empty() { return self.search_template(i, !nowhere, r, &p) }
                let mut b = json_body(&r.body)?;
                if !b.is_object() { return Err(EsError::parse("the search body must be a JSON object")) }
                p.search(&mut b)?;
                p.search_type(&b)?;
                Response::ok(self.search(who, i, !nowhere, b, &p, Options::new(&p)?)?)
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
                let of = frozen(self.views(who, i, Need::Read, Options::new(&p)?)?)?;
                let n = of.len();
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
            ("POST", ["_reindex" | "_update_by_query" | "_delete_by_query", id, "_rethrottle"]) => self.rethrottle(id, r, &p, path),
            ("POST", ["_reindex"]) => self.reindex(who, &need_body(&r.body)?, &p, path),
            (_, ["_tasks", rest @ ..]) => self.task(m, rest, r, &p, path),
            ("GET" | "POST", [i, "_count"]) => {
                p.check(path, &[&QUERY[..], &["routing"]].concat())?;
                let query = self.query_of(who, &r.body, &p, path)?;
                let of = frozen(self.views(who, i, Need::Read, Options::new(&p)?)?)?;
                if let Some(q) = &query { self.makes_sense(&of, &json!({"query": q, "size": 0}))? }
                Response::ok(search::count(&of, query.as_ref())?)
            }
            ("GET" | "POST", [i, "_explain", id]) => {
                p.check(path, &[&QUERY[..], &SOURCE, &["routing"]].concat())?;
                let query = self.query_of(who, &r.body, &p, path)?.ok_or_else(|| EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: query is missing;"))?;
                let (view, routing) = self.one(who, i, Need::Read)?;
                let i = &view.ix.name;
                let Some(e) = search::explain(&view.ix, id, &query, view.only.clone(), view.filter.clone())? else { return Response::with(404, json!({"_index": i, "_id": id, "matched": false})) };
                let mut out = json!({"_index": i, "_id": id, "matched": crate::explain::matched(&e), "explanation": e});
                if SOURCE.iter().any(|k| p.get(k).is_some()) { out["get"] = p.shown()?.embed(id, view.get(id, routed(i, routing.as_deref(), p.get("routing"))?)?, &view.ix.mapping())? }
                Response::ok(out)
            }
            ("GET" | "POST", [i, "_validate", "query"]) => {
                p.check(path, &[&QUERY[..], &["explain", "rewrite", "all_shards"]].concat())?;
                // Whoever may only see the fields doesn't see any records.
                let of = frozen(self.reach(i, Options::new(&p)?, &|n| who.to(n, Need::Read).or_else(|_| who.to(n, Need::Metadata).map(|_| Some(json!({"match_none": {}})))))?)?;
                let body = if r.body.is_empty() { json!({"query": p.query()?.unwrap_or(json!({"match_all": {}}))}) } else { json_body(&r.body)? };
                Response::ok(info::validate(&of, &body, p.flag("explain")? || p.flag("rewrite")? || p.flag("all_shards")?, p.flag("all_shards")?)?)
            }
            ("GET" | "POST", [i, "_field_caps"]) => {
                p.check(path, &["fields", "include_unmapped", "include_empty_fields", "filters", "types"])?;
                if p.get("include_empty_fields") == Some("false") { return Err(EsError::unsupported("[include_empty_fields=false]")) }
                let body = json_body(&r.body)?;
                if let Some(k) = body.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["fields", "runtime_mappings"].contains(&k.as_str())) { return Err(if k == "index_filter" { EsError::unsupported("[index_filter] in [_field_caps]") } else { EsError::parse(format!("[field_caps_request] unknown field [{k}]")) }) }
                let fields = match &body["fields"] { Value::Null => p.list("fields"), Value::String(s) => vec![s.as_str()], Value::Array(a) => a.iter().filter_map(Value::as_str).collect(), _ => return Err(EsError::parse("[fields] must be a name or a list of names")) };
                if fields.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no fields specified;")) }
                // Whoever sees only some of the records doesn't hear about the fields of the others.
                let may = |n: &str| match who.to(n, Need::Read) { Ok(None) => Ok(None), _ => who.to(n, Need::Metadata) };
                let of: Vec<_> = self.reach(i, Options::new(&p)?, &may)?.into_iter().map(|v| Ok((v.ix.name.clone(), match body.get("runtime_mappings") { Some(r) => v.ix.mapping().with_runtime(r)?, None => v.ix.mapping() }))).collect::<Res<_>>()?;
                Response::ok(info::field_caps(&of, &fields, &p.list("filters"), &p.list("types"), p.flag("include_unmapped")?)?)
            }
            ("GET", [i, "_stats", rest @ ..]) if rest.len() < 2 => {
                p.check(path, &["level", "forbid_closed_indices"])?;
                if p.get("level").is_some_and(|l| l == "shards") { return Err(EsError::unsupported("[level=shards]")) }
                let metrics: Vec<&str> = rest.iter().flat_map(|m| m.split(',')).collect();
                let of: Vec<_> = self.views(who, i, Need::Monitor, Options::new(&p)?)?.into_iter().map(|v| v.ix).collect();
                Response::ok(info::stats(&of, &metrics, path)?)
            }
            ("POST", [i, "_close"]) => {
                p.check(path, &[])?;
                let mut closed = json!({});
                for ix in self.named(who, i, &p, true)?.iter().filter(|ix| !ix.is_closed()) { ix.set_closed(true)?; self.contexts.forget(ix); closed[&ix.name] = json!({"closed": true}) }
                Response::ok(json!({"acknowledged": true, "shards_acknowledged": closed != json!({}), "indices": closed}))
            }
            ("POST", [i, "_open"]) => { p.check(path, &[])?; for ix in self.named(who, i, &p, true)?.iter().filter(|ix| ix.is_closed()) { self.open_again(ix)? } Response::ok(json!({"acknowledged": true, "shards_acknowledged": true})) }
            ("POST", [i, "_delete_by_query" | "_update_by_query"]) => self.by_query(who, i, parts[1] == "_update_by_query", &r.body, &p, path),
            ("GET" | "HEAD", [i, "_mapping"]) => { p.check(path, &["local"])?; Response::ok(self.indexes(who, i, Need::Metadata, &p)?.iter().map(|ix| (ix.name.clone(), json!({"mappings": ix.mapping().json}))).collect::<Map<_, _>>().into()) }
            ("GET", [i, "_mapping", "field", names]) => {
                p.check(path, &["include_defaults", "local"])?;
                if p.flag("include_defaults")? { return Err(EsError::unsupported("[include_defaults=true]")) }
                let names: Vec<&str> = names.split(',').collect();
                Response::ok(self.indexes(who, i, Need::Metadata, &p)?.iter().map(|ix| (ix.name.clone(), json!({"mappings": info::field_mappings(&ix.mapping(), &names)}))).collect::<Map<_, _>>().into())
            }
            ("PUT" | "POST", [i, "_mapping"]) => {
                p.check(path, &["write_index_only"])?;
                if p.flag("write_index_only")? { return Err(EsError::unsupported("[write_index_only]")) }
                let (of, body) = (self.some(who, i, &p)?, need_body(&r.body)?);
                // In all of them or in none.
                if of.len() > 1 { for ix in &of { (*ix.mapping()).clone().merge(&body)?; } }
                for ix in of { ix.put_mapping(&body)? }
                Response::ok(json!({"acknowledged": true}))
            }
            ("GET", [i, "_settings", rest @ ..]) if rest.len() < 2 => {
                p.check(path, &["flat_settings", "local"])?;
                let flat = p.flag("flat_settings")?;
                let names: Vec<&str> = rest.iter().flat_map(|n| n.split(',')).filter(|n| !n.is_empty()).collect();
                Response::ok(self.indexes(who, i, Need::Metadata, &p)?.iter().map(|ix| (ix.name.clone(), some_settings(ix, flat, &names))).filter(|(_, s)| names.is_empty() || s.as_object().is_some_and(|s| !s.is_empty())).map(|(name, s)| (name, json!({"settings": s}))).collect::<Map<_, _>>().into())
            }
            ("PUT", [i, "_settings"]) => {
                p.check(path, &["preserve_existing"])?;
                let kept = p.flag("preserve_existing")?;
                let of = self.some(who, i, &p)?;
                let body = need_body(&r.body)?;
                let new = crate::mapping::normalise_settings(Some(body.get("settings").unwrap_or(&body)))?;
                if let Some((k, _)) = new.as_object().into_iter().flatten().find(|(k, _)| !crate::mapping::can_change(k)) { return Err(EsError::bad(format!("Can't update non dynamic settings [[index.{k}]] for open indices [{}]", of.iter().map(|ix| format!("[{}/{}]", ix.name, ix.uuid)).collect::<Vec<_>>().join(", ")))) }
                for ix in of {
                    // Those it has already can stay as they are.
                    let mapping = ix.mapping();
                    let new: Map<String, Value> = new.as_object().into_iter().flatten().filter(|(k, _)| !kept || mapping.settings[k.as_str()].is_null() && *k != "number_of_replicas").map(|(k, v)| (k.clone(), v.clone())).collect();
                    ix.put_settings(&json!(new))?
                }
                Response::ok(json!({"acknowledged": true}))
            }
            (_, [i, "_doc" | "_create", id]) => self.document(m, i, Some(id), parts[1] == "_create", r, &p),
            ("POST", [i, "_doc"]) => self.document(m, i, None, false, r, &p),
            ("GET" | "HEAD", [i, "_source", id]) => {
                p.check(path, &["_source", "_source_includes", "_source_excludes", "_source_exclude_vectors", "realtime", "refresh", "routing"])?;
                let (view, routing) = self.one(who, i, Need::Read)?;
                match view.get(id, routed(i, routing.as_deref(), p.get("routing"))?)? { Some(_) if view.ix.mapping().keeps_none() => Err(EsError::new(404, "resource_not_found_exception", format!("Source not found [{}]/[{id}]", view.ix.name))), Some(d) => Response::ok(p.shown()?.source.show(d.source, &view.ix.mapping(), &|_| false).unwrap_or(json!({}))), None => Err(EsError::new(404, "resource_not_found_exception", format!("Document not found [{}]/[{id}]", view.ix.name))) }
            }
            ("POST", [i, "_update", id]) => {
                p.check(path, &["refresh", "retry_on_conflict", "routing", "require_alias", "if_seq_no", "if_primary_term", "_source", "_source_includes", "_source_excludes", "_source_exclude_vectors"])?;
                let body = need_body(&r.body)?;
                let shown = body.get("_source").cloned().or(p.source()).map(|s| Shown::updated(&s)).transpose()?.flatten();
                who.to(i, Need::Write)?;
                if self.has_pipelines(i) { return self.updated(who, i, id, &body, shown.as_ref(), &p) }
                let to = self.target(who, i, true, p.flag("require_alias")?)?;
                let ix = &to.ix;
                let mut w = ix.begin()?;
                let done = w.update(id, &body, p.how(&to)?)?;
                let mut out = written(&ix.name, &done, &p);
                if let Some(s) = shown { out["get"] = s.after(id, &done, &w, &ix.mapping())? }
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), out)
            }
            // There are none, but clients look before they copy.
            ("GET", ["_data_stream", name]) if !name.contains('*') => { p.check(path, &[])?; Err(EsError::no_index(name)) }
            ("GET", ["_data_stream", ..]) => { p.check(path, &[])?; Response::ok(json!({"data_streams": []})) }
            (_, ["_synonyms", rest @ ..]) => self.synonyms(m, rest, r, &p, path),
            (_, ["_scripts", rest @ ..]) => self.scripts(m, rest, r, &p, path),
            (_, ["_template", rest @ ..]) if rest.len() < 2 => self.old_template(m, rest.first().copied(), r, &p, path),
            (_, ["_index_template" | "_component_template", ..]) => self.template(m, &parts, r, &p, path),
            ("POST", ["_aliases"]) => {
                p.check(path, &[])?;
                let body = need_body(&r.body)?;
                if let Some(k) = body.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?.keys().find(|k| *k != "actions") { return Err(EsError::parse(format!("[aliases] unknown field [{k}]"))) }
                if body["actions"].is_null() { return Err(EsError::bad("No action specified")) }
                self.change_aliases(who, &body["actions"])
            }
            (_, ["_alias" | "_aliases"]) => self.alias(m, None, None, r, &p, path),
            (_, ["_alias", name]) => self.alias(m, None, Some(name), r, &p, path),
            (_, [i, "_alias"]) => self.alias(m, Some(i), None, r, &p, path),
            (_, [i, "_alias", name]) => self.alias(m, Some(i), Some(name), r, &p, path),
            ("PUT" | "POST", ["_aliases", name]) => self.alias(m, None, Some(name), r, &p, path),
            ("PUT" | "POST" | "DELETE", [i, "_aliases", name]) => self.alias(m, Some(i), Some(name), r, &p, path),
            ("GET" | "POST", [i, "_reload_search_analyzers"]) => self.reload(who, i, r, &p, path),
            (_, ["_security", rest @ ..]) => self.security(m, rest, r, &p, path),
            (_, ["_ingest", rest @ ..]) => self.pipelines(m, rest, r, &p, path),
            ("HEAD", [i]) if whole_index(i) => match self.indexes(who, i, Need::Metadata, &p) { Err(e) if e.status != 404 => Err(e), found => Response::head(found.is_ok()) },
            ("GET", [i]) if whole_index(i) => {
                p.check(path, &["flat_settings", "local", "features"])?;
                if p.get("features").is_some() { return Err(EsError::unsupported("[features]")) }
                let flat = p.flag("flat_settings")?;
                Response::ok(self.indexes(who, i, Need::Metadata, &p)?.iter().map(|ix| (ix.name.clone(), json!({"aliases": self.show_aliases(who, &ix.name), "mappings": ix.mapping().json, "settings": settings(ix, flat)}))).collect::<Map<_, _>>().into())
            }
            ("PUT", [i]) if !i.starts_with('_') => { p.check(path, &[])?; who.to(i, Need::Create)?; self.create(who, i, Some(&json_body(&r.body)?))?; Response::ok(json!({"acknowledged": true, "shards_acknowledged": true, "index": i})) }
            ("DELETE", [i]) if whole_index(i) => { p.check(path, &[])?; self.delete(who, i, &p)?; Response::ok(json!({"acknowledged": true})) }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// Whether an answer may be without the indexes that failed, when the request doesn't say.
    fn partial(&self) -> bool { self.cluster().is("search.default_allow_partial_results", true) }
    /// The indexes to change, of which there has to be one.
    fn some(&self, who: &Access, expression: &str, p: &Params) -> Res<Vec<Arc<Index>>> {
        let of = self.indexes(who, expression, Need::Manage, p)?;
        if of.is_empty() && !p.flag("ignore_unavailable")? && !p.flag("allow_no_indices")? { return Err(EsError::no_index(expression)) }
        Ok(of)
    }

    /// The query of a request that has nothing but a query, in its body or in its URL.
    fn query_of(&self, who: &Access, body: &[u8], p: &Params, path: &str) -> Res<Option<Value>> {
        let b = json_body(body)?;
        if let Some(k) = b.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?.keys().find(|k| *k != "query") { return Err(EsError::parse(format!("request does not support [{k}]"))) }
        if !body.is_empty() && let Some(k) = QUERY.iter().find(|k| p.get(k).is_some()) { return Err(EsError::bad(format!("request [{path}] contains unrecognized parameter: [{k}]"))) }
        let mut query = b.get("query").cloned().or(p.query()?);
        if let Some(q) = &mut query { self.look_up(who, q)? }
        Ok(query)
    }
    /// The words and the vectors that a search takes from other records: see `Lookup`.
    fn look_up(&self, who: &Access, body: &mut Value) -> Res<()> {
        crate::query::look_up_terms(body, &mut HashMap::new(), &|index, id, routing| {
            let (view, own) = self.one(who, index, Need::Read)?;
            Ok(view.get(id, routed(index, own.as_deref(), routing)?)?.map(|d| d.source))
        })?;
        crate::near::look_up(body, &|l| {
            let gone = |why: String| EsError::new(404, "status_exception", format!("{why} for lookup query vector builder."));
            if l.index.contains(',') { return Err(EsError::no_index(&l.index)) }
            let of = frozen(self.views(who, &l.index, Need::Read, Options::new(&Params(HashMap::new()))?)?)?;
            let found = search::search(&of, &json!({"query": {"ids": {"values": [l.id]}}, "docvalue_fields": [l.path], "_source": false, "size": 1}), &mut Page::default())?;
            let hit = found["hits"]["hits"].get(0).ok_or_else(|| gone(format!("Document with id [{}] not found in index [{}]", l.id, l.index)))?;
            let v = hit["fields"].get(&l.path).and_then(|v| v.get(0)).ok_or_else(|| gone(format!("Field [{}] not found in document with id [{}]", l.path, l.id)))?;
            if v.is_array() { return Ok(v.clone()) }
            let what = match v { Value::String(_) => "java.lang.String", Value::Bool(_) => "java.lang.Boolean", Value::Number(n) if n.is_f64() => "java.lang.Double", Value::Number(_) => "java.lang.Long", _ => "java.util.HashMap" };
            Err(EsError::bad(format!("Field [{}] in document with id [{}] is of unsupported type [{what}] for lookup query vector builder.", l.path, l.id)))
        })
    }

    fn document(&self, m: &str, i: &str, id: Option<&str>, create: bool, r: &Request, p: &Params) -> Res<Response> {
        match m {
            "PUT" | "POST" => {
                p.check(&r.path, &[&["refresh", "op_type", "pipeline", "routing", "require_alias", "if_seq_no", "if_primary_term"][..], &Versioned::NAMES].concat())?;
                let op = match p.get("op_type") { _ if create => OpType::Create, Some("create") => OpType::Create, None | Some("index") => OpType::Index, Some(x) => return Err(EsError::bad(format!("opType must be 'create' or 'index', found: [{x}]"))) };
                let refresh = p.refresh()?;
                if op == OpType::Create && if_seq(p.number("if_seq_no")?, p.number("if_primary_term")?)?.is_some() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: create operations do not support compare and set. use index instead;")) }
                if p.get("pipeline") == Some("") { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: pipeline cannot be an empty string;")) }
                let version = Versioned::of(p)?.write(op == OpType::Create || id.is_none(), p.get("if_seq_no").is_some())?;
                let at = match version { Some((v, _)) => v as i64, None if op == OpType::Create || id.is_none() => -4, None => -3 };
                let mut c = Coming { index: i.into(), id: id.map(str::to_string), routing: p.get("routing").map(str::to_string), body: need_body(&r.body)?, at, version, if_seq: if_seq(p.number("if_seq_no")?, p.number("if_primary_term")?)?, asked: p.get("pipeline").map(str::to_string) };
                if !self.ingest(&r.who, &mut [&mut c]).remove(0).unwrap_or(Ok(true))? { return Response::ok(dropped(i, id, at)) }
                let to = self.target(&r.who, &c.index, true, p.flag("require_alias")?)?;
                let (id, how) = (c.id.clone().unwrap_or_else(|| self.new_id()), c.how(&to)?);
                let mut w = to.ix.begin()?;
                let done = w.put(&id, &c.body, op, how)?;
                w.finish(refresh)?;
                Response::with(write_status(&done), written(&to.ix.name, &done, &p))
            }
            "GET" | "HEAD" if !create => {
                p.check(&r.path, &[&SOURCE[..], &["realtime", "refresh", "routing"], &Versioned::NAMES].concat())?;
                let (shown, id) = (p.shown()?, id.unwrap());
                let (view, routing) = self.one(&r.who, i, Need::Read)?;
                let doc = view.get(id, routed(i, routing.as_deref(), p.get("routing"))?)?;
                let i = view.ix.name.as_str();
                Versioned::of(p)?.check(i, id, doc.as_ref())?;
                Response::with(if doc.is_some() { 200 } else { 404 }, shown.show(i, id, doc, &view.ix.mapping())?)
            }
            "DELETE" if !create => {
                p.check(&r.path, &[&["refresh", "routing", "if_seq_no", "if_primary_term"][..], &Versioned::NAMES].concat())?;
                let version = Versioned::of(p)?.write(false, p.get("if_seq_no").is_some())?;
                // One with a version of its own is remembered, so it needs an index.
                let to = self.target(&r.who, i, version.is_some(), false)?;
                let mut w = to.ix.begin()?;
                let done = w.delete(id.unwrap(), How { version, ..p.how(&to)? })?;
                w.finish(p.refresh()?)?;
                Response::with(write_status(&done), written(&to.ix.name, &done, &p))
            }
            _ => Err(EsError::unsupported(format!("{m} {}", r.path))),
        }
    }

    fn bulk(&self, who: &Access, default: Option<&str>, body: &[u8], p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["refresh", "pipeline", "routing", "require_alias", "_source", "_source_includes", "_source_excludes", "_source_exclude_vectors"])?;
        let (refresh, need_alias, started) = (p.refresh()?, p.flag("require_alias")?, std::time::Instant::now());
        // Read the whole request before changing anything, so a malformed one does nothing.
        let mut ops = vec![];
        let mut lines = body.split(|b| *b == b'\n').enumerate().filter(|(_, l)| !l.iter().all(u8::is_ascii_whitespace));
        let mut cut = false;
        while let Some((n, line)) = lines.next() {
            let bad = |why: &str| EsError::bad(format!("Malformed action/metadata line [{}], {why}", n + 1));
            let head = json::read(line).map_err(|e| bad(&e.to_string()))?;
            let Some((action, meta)) = head.as_object().filter(|o| o.len() == 1).and_then(|o| o.iter().next()) else { return Err(bad("expected FIELD_NAME but found [END_OBJECT]")) };
            let action = match action.as_str() { "index" => "index", "create" => "create", "update" => "update", "delete" => "delete", x => return Err(bad(&format!("unknown action [{x}]"))) };
            for k in meta.as_object().ok_or_else(|| bad("expected an object"))?.keys() { if !["_index", "_id", "retry_on_conflict", "require_alias", "pipeline", "routing", "if_seq_no", "if_primary_term", "_source", "version", "version_type"].contains(&k.as_str()) { return Err(bad(&format!("Speir doesn't support [{k}]"))) } }
            let need_alias = match &meta["require_alias"] { Value::Null => need_alias, Value::Bool(b) => *b, _ => return Err(bad("[require_alias] must be true or false")) };
            let index = meta["_index"].as_str().or(default).ok_or_else(|| bad("index is missing"))?.to_string();
            let id = match &meta["_id"] { Value::Null => None, Value::String(s) => Some(s.clone()), v @ Value::Number(_) => Some(v.to_string()), _ => return Err(bad("[_id] must be a string")) };
            if id.is_none() && ["update", "delete"].contains(&action) { return Err(bad("an id is required")) }
            let pipeline = match &meta["pipeline"] { Value::Null => p.get("pipeline").map(str::to_string), Value::String(s) => Some(s.clone()), _ => return Err(bad("[pipeline] must be a string")) };
            let body = if action == "delete" { Value::Null } else {
                // (Elasticsearch leaves out a last one without a record.)
                let Some((n, line)) = lines.next() else { cut = true; break };
                json::read(line).map_err(|e| EsError::bad(format!("line {} isn't valid JSON: {e}", n + 1)))?
            };
            let routing = match &meta["routing"] { Value::Null => p.get("routing").map(str::to_string), Value::String(s) => Some(s.clone()), v @ Value::Number(_) => Some(v.to_string()), _ => return Err(bad("[routing] must be a string")) };
            let number = |k: &str| -> Res<Option<u64>> { match &meta[k] { Value::Null => Ok(None), v => v.as_u64().map(Some).ok_or_else(|| bad(&format!("[{k}] must be a whole number"))) } };
            let if_seq = if_seq(number("if_seq_no")?, number("if_primary_term")?)?;
            if action == "create" && if_seq.is_some() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: create operations do not support compare and set. use index instead;")) }
            let versioned = Versioned::read(meta)?;
            if action == "update" && (versioned.at.is_some() || versioned.kind.is_some()) { return Err(EsError::bad("Update requests do not support versioning. Please use `if_seq_no` and `if_primary_term` instead")) }
            let version = versioned.write(action == "create" || id.is_none(), if_seq.is_some())?;
            let shown = if action != "update" { None } else { body.get("_source").or(meta.get("_source")).cloned().or(p.source()).map(|s| Shown::updated(&s)).transpose()?.flatten() };
            ops.push(Op { action, index, need_alias, id, pipeline, routing, if_seq, version, shown, body });
        }
        if ops.is_empty() { return Err(if cut { EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no requests added;") } else { EsError::parse("request body is required") }) }
        let (mut items, mut errors) = (vec![Value::Null; ops.len()], false);
        let took = self.bulk_ingest(who, &mut ops, &mut items, &mut errors);
        let mut targets: BTreeMap<(String, bool), Res<Target>> = BTreeMap::new();
        for (n, op) in ops.iter_mut().enumerate() {
            if !items[n].is_null() { continue }
            if op.id.is_none() { op.id = Some(self.new_id()) }
            // A delete doesn't create an index, unless it has a version that has to be remembered.
            let create = op.action != "delete" || op.version.is_some();
            let known = targets.get(&(op.index.clone(), op.need_alias));
            if known.is_some_and(|t| t.is_ok() || !create) { continue }
            targets.insert((op.index.clone(), op.need_alias), self.target(who, &op.index, create, op.need_alias).and_then(|t| t.ix.check_open().map(|_| t)));
        }
        let waits: Vec<bool> = items.iter().map(Value::is_null).collect();
        let mut item = |n: usize, op: &Op, name: &str, r: Res<(Written, Option<Value>)>| {
            let mut v = match &r { Ok((w, None)) => written(name, w, p), Ok((w, Some(get))) => { let mut v = written(name, w, p); v["get"] = get.clone(); v } Err(e) => { errors = true; json!({"_index": name, "_id": op.id, "error": e.body()}) } };
            v["status"] = json!(match &r { Ok((w, _)) => write_status(w), Err(e) => e.status });
            items[n] = json!({op.action: v});
        };
        // Each index's writes happen in order under one lock and are made durable together, whatever name they came by.
        let mut by_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (n, op) in ops.iter_mut().enumerate().filter(|(n, _)| waits[*n]) {
            let routed = targets[&(op.index.clone(), op.need_alias)].as_ref().map_err(EsError::clone).and_then(|t| Ok((t.ix.name.clone(), t.routed(op.routing.as_deref())?.map(str::to_string))));
            match routed { Ok((index, routing)) => { op.routing = routing; by_index.entry(index).or_default().push(n) } Err(e) => { let name = op.index.clone(); item(n, op, &name, Err(e)) } }
        }
        let indexes: BTreeMap<String, Arc<Index>> = targets.into_values().filter_map(Res::ok).map(|t| (t.ix.name.clone(), t.ix)).collect();
        for (name, which) in &by_index {
            let ix = &indexes[name];
            let mut w = ix.begin()?;
            for n in which {
                let op = &ops[*n];
                let id = op.id.as_deref().expect("every operation has an id by now");
                let how = How { routing: op.routing.as_deref(), if_seq: op.if_seq, version: op.version };
                let done = match op.action { "delete" => w.delete(id, how), "update" => w.update(id, &op.body, how), "create" => w.put(id, &op.body, OpType::Create, how), _ => w.put(id, &op.body, OpType::Index, how) };
                item(*n, op, name, done.and_then(|d| { let shown = op.shown.as_ref().map(|s| s.after(id, &d, &w, &ix.mapping())).transpose()?; Ok((d, shown)) }));
            }
            w.finish(refresh)?;
        }
        let mut out = json!({"errors": errors, "took": started.elapsed().as_millis() as u64});
        if let Some(ms) = took { out["ingest_took"] = json!(ms) }
        out["items"] = Value::Array(items);
        Response::ok(out)
    }

    /// Take the records of a bulk request through their pipelines. Those that end there get their answer. Of an update that's
    /// the record that's saved when there's none yet. It says how long it took, if there was any pipeline.
    fn bulk_ingest(&self, who: &Access, ops: &mut [Op], items: &mut [Value], errors: &mut bool) -> Option<u64> {
        let started = Instant::now();
        let mut which: Vec<(usize, Coming)> = vec![];
        for (n, op) in ops.iter_mut().enumerate() {
            let part = part_of(op);
            if op.action == "delete" || part.is_some_and(|k| !op.body[k].is_object()) { continue }
            let body = match part { Some(k) => op.body[k].take(), None => op.body.take() };
            // (A record that an update makes doesn't know its id yet, and only `upsert` goes through the pipeline of the request.)
            which.push((n, Coming { index: op.index.clone(), id: op.id.clone().filter(|_| part.is_none()), routing: op.routing.clone(), body, at: match op.version { Some((v, _)) => v as i64, None if op.action == "create" => -4, None => -3 }, version: op.version, if_seq: op.if_seq, asked: op.pipeline.clone().filter(|_| part != Some("doc")) }));
        }
        let done = self.ingest(who, &mut which.iter_mut().map(|w| &mut w.1).collect::<Vec<_>>());
        let any = done.iter().any(Option::is_some);
        for ((n, c), done) in which.into_iter().zip(done) {
            let op = &mut ops[n];
            let part = part_of(op);
            match done {
                Some(Err(e)) => { *errors = true; items[n] = json!({op.action: {"_index": op.index, "_id": op.id, "status": e.status, "error": e.body()}}); }
                Some(Ok(false)) => { let mut v = dropped(&op.index, op.id.as_deref(), c.at); v["status"] = json!(200); items[n] = json!({op.action: v}); }
                // (An update stays with the record that it's for.)
                _ => { op.routing = c.routing; if let Some(k) = part { op.body[k] = c.body } else { (op.index, op.id, op.if_seq, op.version, op.body) = (c.index, c.id, c.if_seq, c.version, c.body) } }
            }
        }
        any.then(|| started.elapsed().as_millis() as u64)
    }

    fn security(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        if !self.locked { return Err(EsError::bad("API keys need a password: start Speir with SPEIR_PASSWORD. Without one everybody can read and change everything")) }
        if let ("GET", ["_authenticate"]) = (m, rest) { p.check(path, &[])?; return Response::ok(keys::who(&r.who)) }
        // As in Elasticsearch, a key can't make another one that could do more. Here it can't make any.
        if let Access::Key(_) = r.who { return Err(EsError::new(403, "security_exception", "only the password can manage API keys, not another API key")) }
        match (m, rest) {
            ("POST" | "PUT", ["api_key"]) => {
                p.check(path, &["refresh"])?;
                let names = self.names();
                let check = |name: &str, q: &Value| search::count(&frozen(self.views(&r.who, name, Need::Read, Options::new(p)?.ignoring())?)?, Some(q)).map(|_| ());
                Response::ok(self.keys.create(&need_body(&r.body)?, check, &names.all().cloned().collect::<Vec<_>>())?)
            }
            ("GET", ["api_key"]) => { p.check(path, &["id", "name", "owner"])?; Response::ok(self.keys.list(p.get("id"), p.get("name"))?) }
            ("DELETE", ["api_key"]) => { p.check(path, &[])?; Response::ok(self.keys.delete(&need_body(&r.body)?)?) }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }

    /// Whether a search has nothing in it that's wrong whatever it's about.
    fn well_formed(&self, b: &Value) -> Res<()> {
        let o = b.as_object().ok_or_else(|| EsError::parse("the search body must be a JSON object"))?;
        if let Some((k, _)) = o.iter().find(|(_, v)| v.is_null()) { return Err(EsError::parse(format!("Unknown key for a VALUE_NULL in [{k}]."))) }
        match o.get("timeout") { None => {} Some(Value::String(t)) => drop(contexts::time("timeout", t)?), Some(t @ (Value::Number(_) | Value::Bool(_))) => drop(contexts::time("timeout", &t.to_string())?), Some(t) => return Err(EsError::parse(format!("Unknown key for a {} in [timeout].", crate::error::token(t)))) }
        Ok(())
    }
    /// A search that reaches no index finds nothing, but still has to make sense: this tries it on an empty index. What's wrong
    /// with the fields doesn't count, as there are none.
    fn makes_sense(&self, of: &[Frozen], body: &Value) -> Res<()> {
        if !of.is_empty() { return Ok(()) }
        let mut asked = vec![body.clone()];
        // What's wrong with a field can hide what's wrong with the rest.
        for only in [&["query"][..], &["aggs", "aggregations"]] { asked.push(body.as_object().into_iter().flatten().filter(|(k, _)| only.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect::<Map<_, _>>().into()) }
        let empty = self.nothing()?;
        for b in &asked { match search::search(std::slice::from_ref(&empty), b, &mut Page::default()) { Err(e) if !e.is_alone() => return Err(e), _ => {} } }
        Ok(())
    }
    /// An empty index that isn't anywhere: its files are gone once it's open.
    fn nothing(&self) -> Res<Frozen> {
        let mut kept = self.nothing.lock().unwrap();
        if kept.is_none() {
            let made = Mutex::new(None);
            Index::try_out(&self.root, "nothing", &Mapping::create(None, None)?, &|ix| { *made.lock().unwrap() = Some(Frozen::new(ix.clone(), None, None)?); Ok(()) })?;
            *kept = made.into_inner().unwrap();
        }
        kept.clone().ok_or_else(|| EsError::internal("no empty index"))
    }

    /// A search in some indexes, in a point in time, or the first page of a scroll. `named` is whether the request said which.
    fn search(&self, who: &Access, expression: &str, named: bool, mut b: Value, p: &Params, options: Options) -> Res<Value> {
        self.well_formed(&b)?;
        // Only scripts can take so long that it matters.
        let most = p.get("timeout").or(b["timeout"].as_str()).map_or(Ok(Duration::ZERO), |t| contexts::time("timeout", t))?;
        let _until = Until::new((!most.is_zero()).then(|| Instant::now() + most));
        self.look_up(who, &mut b)?;
        let Some(o) = b.as_object_mut() else { return Err(EsError::parse("the search body must be a JSON object")) };
        let mut take = |k: &str| o.shift_remove(k).filter(|v| !v.is_null());
        let (pit, slice) = (take("pit"), take("slice").map(|s| contexts::slice(&s)).transpose()?);
        let boosts = take("indices_boost");
        let of = || -> Res<Vec<Frozen>> { let mut of = frozen(self.views(who, expression, Need::Read, options)?)?; if let Some(b) = &boosts { self.boost(&mut of, b, options)? } Ok(of) };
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
            let mut page = Page::new(Paging::Scroll, slice, None).typed(p.flag("typed_keys")?);
            let of = of()?;
            if let Some(n) = b["size"].as_u64() { of.iter().try_for_each(|f| f.takes_batch(n as usize))? }
            self.makes_sense(&of, &b)?;
            let found = whole(search::search(&of, &b, &mut page)?, p, self.partial())?;
            // These are only on the first page.
            for k in ["aggs", "aggregations", "suggest"] { b.as_object_mut().unwrap().shift_remove(k); }
            let id = self.contexts.open(who, of, keep, Some(Scroll { body: b, page }))?;
            return answer(Some(("_scroll_id", &id)), found, p);
        }
        let Some(pit) = pit else {
            if slice.is_some() { invalid(&["[slice] can only be used with [scroll] or [point-in-time] requests".into()])? }
            if p.flag("rest_total_hits_as_int")? { match &b["track_total_hits"] { Value::Null => b["track_total_hits"] = json!(true), Value::Bool(_) => {}, n => return Err(EsError::bad(format!("[rest_total_hits_as_int] cannot be used if the tracking of total hits is not accurate, got {n}"))) } }
            let of = of()?;
            self.makes_sense(&of, &b)?;
            return answer(None, whole(search::search(&of, &b, &mut Page::default().typed(p.flag("typed_keys")?))?, p, self.partial())?, p)
        };
        let pit = pit.as_object().ok_or_else(|| EsError::parse("[pit] must be an object"))?;
        if let Some(k) = pit.keys().find(|k| *k != "id" && *k != "keep_alive") { return Err(EsError::parse(format!("[pit] unknown field [{k}]"))) }
        let id = pit.get("id").and_then(Value::as_str).ok_or_else(|| EsError::bad("point in time id is not provided"))?;
        if named { wrong.push("[indices] cannot be used with point in time. Do not specify any index with point in time.".into()) }
        for (k, what) in [("ignore_unavailable", "indicesOptions"), ("allow_no_indices", "indicesOptions"), ("expand_wildcards", "indicesOptions"), ("routing", "routing"), ("preference", "preference")] { if p.get(k).is_some() && !wrong.iter().any(|w| w.starts_with(&format!("[{what}]"))) { wrong.push(format!("[{what}] cannot be used with point in time")) } }
        invalid(&wrong)?;
        let keep = pit.get("keep_alive").and_then(Value::as_str).map(|k| contexts::keep("keep_alive", k)).transpose()?;
        let context = self.contexts.get(who, id, false)?;
        context.used(keep);
        let mut same = b.clone();
        for k in ["search_after", "size", "track_total_hits"] { same.as_object_mut().unwrap().shift_remove(k); }
        self.makes_sense(&context.of, &same)?;
        let same = json!([same, slice]).to_string();
        let total = context.counted.lock().unwrap().as_ref().filter(|(k, _)| *k == same).map(|(_, n)| *n);
        let mut page = Page::new(Paging::Moment, slice, total).typed(p.flag("typed_keys")?);
        let boosted = boosts.map(|b| { let mut of = context.of.clone(); self.boost(&mut of, &b, options).map(|()| of) }).transpose()?;
        let found = whole(search::search(boosted.as_ref().unwrap_or(&context.of), &b, &mut page)?, p, self.partial())?;
        if let Some(n) = page.total { *context.counted.lock().unwrap() = Some((same, n)) }
        context.used(None);
        answer(Some(("pit_id", id)), found, p)
    }

    /// The next page of a scroll. Without `keep` it's the last one that's asked for.
    fn next_page(&self, who: &Access, id: &str, keep: Option<&str>, p: &Params) -> Res<Value> {
        let keep = keep.map(|k| contexts::keep("scroll", k)).transpose()?;
        let context = self.contexts.get(who, id, true)?;
        context.used(keep);
        // One at a time: two requests at once get two different pages.
        let mut scroll = context.scroll.as_ref().expect("it's a scroll").lock().map_err(|_| EsError::internal("an earlier page of this scroll crashed"))?;
        let Scroll { body, page } = &mut *scroll;
        let found = search::search(&context.of, body, page)?;
        drop(scroll);
        context.used(None);
        if keep.is_none() { self.contexts.close(who, &[id], true)?; }
        answer(keep.map(|_| ("_scroll_id", id)), found, p)
    }

    /// `indices_boost`: scores in some indexes count for more. The first name that fits an index is the one that counts.
    fn boost(&self, of: &mut [Frozen], asked: &Value, o: Options) -> Res<()> {
        let list = asked.as_array().ok_or_else(|| EsError::parse("Unknown key for a START_OBJECT in [indices_boost]."))?;
        let mut left: Vec<&mut Frozen> = of.iter_mut().collect();
        for one in list {
            let Some((name, factor)) = one.as_object().filter(|o| o.len() == 1).and_then(|o| Some((o.keys().next()?, o.values().next()?.as_f64()?))) else { return Err(EsError::parse("each of [indices_boost] must be an object with the name of an index and a number")) };
            if factor < 0.0 { return Err(EsError::bad(format!("negative [boost] are not allowed in [indices_boost], got [{factor}] for [{name}]"))) }
            let fits: Vec<String> = self.reach(name, o.closed_ok(), &|_| Ok(None))?.into_iter().map(|v| v.ix.name.clone()).collect();
            left.retain_mut(|f| { let fits = fits.contains(&f.index.name); if fits { f.boost = factor as f32 } !fits });
        }
        Ok(())
    }

    fn mget(&self, who: &Access, default: Option<&str>, body: &Value, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &[&SOURCE[..], &["realtime", "refresh", "routing"]].concat())?;
        let common = p.shown()?;
        let list: Vec<Value> = match (body["ids"].as_array(), body["docs"].as_array()) { (Some(ids), None) => ids.iter().map(|i| json!({"_id": i})).collect(), (None, Some(d)) => d.clone(), (None, None) => vec![], _ => return Err(EsError::parse("[_mget] needs either [ids] or [docs]")) };
        if list.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no documents to get;")) }
        let mut docs = vec![];
        for d in list {
            if let Some(k) = d.as_object().into_iter().flat_map(|o| o.keys()).find(|k| !["_index", "_id", "_source", "routing", "stored_fields", "version", "version_type"].contains(&k.as_str())) { return Err(EsError::unsupported(format!("[{k}] in [_mget]"))) }
            let index = d["_index"].as_str().or(default).ok_or_else(|| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: index is missing for doc {};", docs.len())))?;
            let id = d["_id"].as_str().map(str::to_string).or_else(|| d["_id"].as_i64().map(|n| n.to_string())).ok_or_else(|| EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: id is missing for doc {};", docs.len())))?;
            // Elasticsearch doesn't know it here, though it does in the URL.
            if d["_source"].get("exclude_vectors").is_some() { return Err(EsError::bad("Expected text but found FIELD_NAME: [exclude_vectors] isn't known in the [_source] of [_mget]. Use [_source_exclude_vectors] in the URL.")) }
            let own = (d.get("_source").is_some() || d.get("stored_fields").is_some()).then(|| Shown::parse(d.get("_source"), d.get("stored_fields"))).transpose()?;
            let routing = d["routing"].as_str().map(str::to_string).or_else(|| d["routing"].as_i64().map(|n| n.to_string())).or(p.get("routing").map(str::to_string));
            let version = Versioned::read(&d)?;
            docs.push(match self.one(who, index, Need::Read).and_then(|(v, alias)| { let doc = v.get(&id, routed(index, alias.as_deref(), routing.as_deref())?)?; version.check(&v.ix.name, &id, doc.as_ref())?; own.as_ref().unwrap_or(&common).show(&v.ix.name, &id, doc, &v.ix.mapping()) }) { Ok(doc) => doc, Err(e) => {
                let mut error = e.body();
                error["root_cause"] = json!([e.body()]);
                // This one is about the index itself, whatever name it was asked for by.
                let of = if e.kind == "routing_missing_exception" { self.names().of(index).first().map_or(index.to_string(), |ix| ix.name.clone()) } else { index.to_string() };
                json!({"_index": of, "_id": id, "error": error})
            } });
        }
        Response::ok(json!({"docs": docs}))
    }

    fn msearch(&self, who: &Access, default: &str, body: &[u8], p: &Params, path: &str, templates: bool) -> Res<Response> {
        p.check(path, &["max_concurrent_searches", "rest_total_hits_as_int", "typed_keys", "routing"])?;
        let lines: Vec<&[u8]> = body.split(|b| *b == b'\n').collect();
        let lines = lines.strip_suffix(&[&b""[..]]).unwrap_or(&lines);
        if lines.is_empty() || !lines.len().is_multiple_of(2) { return Err(EsError::parse("[_msearch] needs a header line and a body line for each search")) }
        let (started, options) = (std::time::Instant::now(), Options::new(p)?);
        let responses: Vec<Value> = lines.chunks(2).map(|c| {
            let asked = if templates { Some(crate::scripts::templates::Asked::read(&json_body(c[1])?, None)?) } else { None };
            let run = || -> Res<Value> {
                let head = json_body(c[0])?;
                for k in head.as_object().into_iter().flat_map(|o| o.keys()) { if k != "index" && k != "routing" && !HARMLESS.contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in an [_msearch] header"))) } }
                let names = match &head["index"] { Value::String(s) => s.clone(), Value::Array(a) => a.iter().map(|v| v.as_str().ok_or_else(|| EsError::bad("[index] must be a name or a list of names"))).collect::<Res<Vec<_>>>()?.join(","), Value::Null => default.into(), _ => return Err(EsError::bad("[index] must be a name or a list of names")) };
                let mut r = self.search(who, &names, !head["index"].is_null() || default != "_all", match &asked { Some(a) => self.one_of_many(a, p)?, None => json_body(c[1])? }, p, options.header(&head)?)?;
                r["status"] = json!(200);
                Ok(r)
            };
            // One malformed search fails the whole request; one that can't run only fails itself.
            run().or_else(|e| if templates { Ok(e.response()) } else if e.kind == "parsing_exception" || e.reason.starts_with("[rest_total_hits_as_int]") { Err(e) } else { Ok(e.response()) })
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
        let most = |k: &str| mapping.as_ref().map_or(if k == "analyze.max_token_count" { 10_000 } else { usize::MAX }, |m| m.limit(k));
        let (most_tokens, most_chars, mut chars) = (most("analyze.max_token_count"), most("analyze.max_char_count"), 0);
        let over = |what: &str, k: &str, most: usize| EsError::bad(format!("The number of {what} produced by calling _analyze has exceeded the allowed maximum of [{most}]. This limit can be set by changing the [index.{k}] index level setting."));
        for text in texts {
            let words = analyzer.words(text);
            crate::analysis::scripted::wrong()?;
            let units = |to: usize| text[..to].encode_utf16().count();
            for w in &words.list {
                let mut t = json!({"token": w.text, "start_offset": from + units(w.start), "end_offset": from + units(w.end), "type": w.kind, "position": place + w.place});
                if w.len > 1 { t["positionLength"] = json!(w.len) }
                tokens.push(t);
                chars += w.text.encode_utf16().count();
                if tokens.len() > most_tokens { return Err(over("tokens", "analyze.max_token_count", most_tokens)) }
                if chars > most_chars { return Err(over("characters", "analyze.max_char_count", most_chars)) }
            }
            place += words.next + analyzer.gap().unwrap_or(100) as i32;
            from += text.encode_utf16().count() + 1;
        }
        Response::ok(json!({"tokens": tokens}))
    }
}

/// Elasticsearch keeps every setting as a text.
fn texts(v: &Value) -> Value {
    match v { Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), texts(v))).collect(), Value::Array(a) => a.iter().map(texts).collect(), Value::String(_) | Value::Null => v.clone(), _ => json!(v.to_string()) }
}
fn settings(ix: &Index, flat: bool) -> Value { some_settings(ix, flat, &[]) }
/// Those with these names, which can have wildcards.
fn some_settings(ix: &Index, flat: bool, names: &[&str]) -> Value {
    // As they were sent, also the ones that do nothing here.
    let mut s = json!({"number_of_shards": "1", "number_of_replicas": "0", "uuid": ix.uuid, "provided_name": ix.name});
    if let Some(t) = cluster::created(&ix.uuid) { s["creation_date"] = json!(t.to_string()) }
    for (k, v) in ix.mapping().settings.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) { s[k] = v.clone() }
    if !names.is_empty() && !names.contains(&"_all") {
        let wanted: Map<String, Value> = templates::flat(&s).as_object().into_iter().flatten().filter(|(k, _)| names.iter().any(|n| search::glob(n, k))).map(|(k, v)| (k.strip_prefix("index.").unwrap_or(k).to_string(), v.clone())).collect();
        if wanted.is_empty() { return json!({}) }
        s = json!(wanted);
    }
    if flat { templates::flat(&s) } else { templates::nested(&s) }
}
/// Whether a path of one part is about indexes.
fn whole_index(name: &str) -> bool { !name.starts_with('_') || name == "_all" }
/// Where the record is in an update that there may be none for yet.
fn part_of(op: &Op) -> Option<&'static str> { if op.action != "update" { None } else if op.body["doc_as_upsert"] == true { Some("doc") } else { Some("upsert") } }
/// With `rest_total_hits_as_int`, the total is only a number.
fn as_number(mut r: Value, p: &Params) -> Res<Value> {
    if p.flag("rest_total_hits_as_int")? {
        r["hits"]["total"] = r["hits"]["total"].get("value").cloned().unwrap_or(json!(-1));
        for hit in r["hits"]["hits"].as_array_mut().into_iter().flatten() { if let Some(i) = hit.get_mut("inner_hits") { totals(i) } }
        if let Some(a) = r.get_mut("aggregations") { totals(a) }
    }
    Ok(r)
}
/// The same for the hits inside others, and those in aggregations.
fn totals(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(totals),
        Value::Object(o) => {
            if let Some(h) = o.get_mut("hits").filter(|h| h["hits"].is_array()) && let Some(n) = h["total"].get("value").cloned() { h["total"] = n }
            for (k, v) in o { if k != "_source" && k != "fields" { totals(v) } }
        }
        _ => {}
    }
}
/// Without `allow_partial_search_results`, an index that couldn't be searched is an error.
fn whole(found: Value, p: &Params, usual: bool) -> Res<Value> {
    if found["_shards"]["failed"] != 0 && !(if p.get("allow_partial_search_results").is_some() { p.flag("allow_partial_search_results")? } else { usual }) { return Err(EsError::new(400, "search_phase_execution_exception", format!("Partial shards failure: {}", found["_shards"]["failures"][0]["reason"]["reason"].as_str().unwrap_or_default()))) }
    Ok(found)
}
/// What a page of a scroll or of a point in time says, which begins with how to go on.
fn answer(id: Option<(&str, &str)>, found: Value, p: &Params) -> Res<Value> {
    let mut r = json!({});
    if let Some((k, id)) = id { r[k] = json!(id) }
    if let (Some(r), Value::Object(rest)) = (r.as_object_mut(), found) { r.extend(rest) }
    as_number(r, p)
}
