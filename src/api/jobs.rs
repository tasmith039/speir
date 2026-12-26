//! Requests that go through many records and write them: `_update_by_query`, `_delete_by_query` and `_reindex`. Each
//! reads the records as they were when it began, a batch at a time, and only takes the write lock for one batch, so
//! other writes go on in between. With `wait_for_completion=false` it carries on by itself, and `_tasks` says how far it is.
use super::*;
use crate::painless::Rules;
use crate::scripts::updates::{self, Changer, Record};
use crate::scripts::{Context, Script};
use std::sync::Condvar;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Records in a batch, unless the request says otherwise.
const BATCH: usize = 1000;
/// Write a part of a batch once its records are this large together.
const BATCH_BYTES: usize = 4 << 20;
const READ: usize = 100;
/// How many can run without anybody waiting for them, and how many of the finished ones are remembered.
const RUNNING: usize = 20;
const REMEMBERED: usize = 1000;
pub const NODE: &str = "speir";

#[derive(Clone, Copy, PartialEq)]
enum Kind { Update, Delete, Reindex }

struct Job {
    kind: Kind,
    from: Vec<Frozen>,
    /// What to search for in each.
    read: Value,
    sorted: bool,
    batch: usize,
    most: Option<u64>,
    slice: Option<(u64, u64)>,
    slices: u64,
    /// How many records to do in a second.
    rate: f64,
    proceed: bool,
    /// Whether a script is told what versions the records have.
    versions: bool,
    refresh: bool,
    pipeline: Option<String>,
    /// What it says about a script that changes each of them.
    script: Option<Value>,
    to: Option<Dest>,
}
struct Dest { index: String, op: OpType, routing: Routing, version: Option<bool> }
/// What to do with a record that a script changed: where it goes, and whether it's to be deleted there.
#[derive(Default)]
struct Changed { index: Option<String>, routed: bool, versioned: bool, delete: bool }
#[derive(PartialEq)]
enum Routing { Keep, Discard, Is(String) }

#[derive(Clone, Default)]
struct Counts { total: u64, updated: u64, created: u64, deleted: u64, batches: u64, conflicts: u64, noops: u64, throttled: Duration }

/// How many records a second a job may do, and until when it waits because of that.
struct Pace { rate: f64, wait: Option<Wait> }
#[derive(Clone, Copy)]
struct Wait { until: Instant, all: Duration }
/// The longest wait between two batches.
const LONGEST_WAIT: Duration = Duration::from_secs(3600);
/// A time as Elasticsearch writes it for people, such as `1.9s`: in the largest unit there's a whole one of, with at most one decimal.
fn time(d: Duration) -> String {
    let s = d.as_secs_f64();
    let Some((unit, name)) = [(86_400.0, "d"), (3600.0, "h"), (60.0, "m"), (1.0, "s"), (1e-3, "ms"), (1e-6, "micros"), (1e-9, "nanos")].into_iter().find(|(u, _)| s >= *u) else { return "0s".into() };
    format!("{}{name}", (s / unit * 10.0).floor() / 10.0)
}
impl Pace { fn shown(&self) -> f64 { if self.rate.is_finite() { self.rate } else { -1.0 } } }
/// `requests_per_second`, as a number that can be infinite.
fn rate(p: &Params) -> Res<Option<f64>> {
    let Some(r) = p.get("requests_per_second") else { return Ok(None) };
    match r.parse::<f32>() { Ok(-1.0) => Ok(Some(f64::INFINITY)), Ok(n) if n > 0.0 => Ok(Some(f64::from(n))), _ => Err(EsError::bad("[requests_per_second] must be a float greater than 0. Use -1 to disable throttling.")) }
}

#[derive(Default)]
pub struct Tasks { next: AtomicU64, all: Mutex<BTreeMap<u64, Arc<Task>>> }
struct Task {
    id: u64,
    kind: Kind,
    about: String,
    owner: Option<String>,
    since: i64,
    started: Instant,
    cancelled: AtomicBool,
    pace: Mutex<Pace>,
    /// Wakes a job that waits.
    sooner: Condvar,
    /// For each slice, if there are any.
    counts: Mutex<Vec<Counts>>,
    done: Mutex<Option<(Value, Duration)>>,
    finished: Condvar,
}

impl Task {
    fn done(&self) -> MutexGuard<'_, Option<(Value, Duration)>> { self.done.lock().unwrap_or_else(|e| e.into_inner()) }
    fn count(&self, slice: usize, f: impl FnOnce(&mut Counts)) { f(&mut self.counts.lock().unwrap_or_else(|e| e.into_inner())[slice]) }
    fn written(&self, slice: usize) -> u64 { let mut n = 0; self.count(slice, |c| n = c.updated + c.created + c.deleted); n }
    fn pace(&self) -> MutexGuard<'_, Pace> { self.pace.lock().unwrap_or_else(|e| e.into_inner()) }
    /// Wait until it's time for the next batch, after one of `n` records that began then.
    fn rest(&self, slice: usize, began: Instant, n: usize) {
        let mut pace = self.pace();
        let due = Duration::try_from_secs_f64(n as f64 / pace.rate).unwrap_or(LONGEST_WAIT).saturating_sub(began.elapsed()).min(LONGEST_WAIT);
        if due.is_zero() { return }
        pace.wait = Some(Wait { until: Instant::now() + due, all: due });
        let all = loop {
            let Some(w) = pace.wait else { break Duration::ZERO };
            let left = w.until.saturating_duration_since(Instant::now());
            if left.is_zero() || self.stopped() { break w.all }
            pace = self.sooner.wait_timeout(pace, left).unwrap_or_else(|e| e.into_inner()).0;
        };
        pace.wait = None;
        drop(pace);
        self.count(slice, |c| c.throttled += all);
    }
    /// Another pace. One that waits now goes on sooner when that's faster, but not later when it's slower.
    fn set_pace(&self, rate: f64) {
        let mut pace = self.pace();
        if rate > pace.rate && let Some(w) = pace.wait {
            let left = w.until.saturating_duration_since(Instant::now()).mul_f64(pace.rate / rate);
            pace.wait = Some(Wait { until: Instant::now() + left, all: left });
        }
        pace.rate = rate;
        self.sooner.notify_all();
    }
    fn stopped(&self) -> bool { self.cancelled.load(Ordering::Relaxed) }

    /// `human` is how Elasticsearch writes the results that it keeps.
    fn counted(&self, human: bool) -> Value {
        let (rate, until) = { let p = self.pace(); (p.shown(), p.wait.map_or(Duration::ZERO, |w| w.until.saturating_duration_since(Instant::now()))) };
        let counts = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        let several = counts.len() as f64;
        let one = |n: Option<usize>, c: &Counts| {
            let mut v = json!({});
            if let Some(n) = n { v["slice_id"] = json!(n) }
            v["total"] = json!(c.total);
            if self.kind != Kind::Delete || human { v["updated"] = json!(c.updated) }
            if self.kind == Kind::Reindex || human { v["created"] = json!(c.created) }
            for (k, x) in [("deleted", json!(c.deleted)), ("batches", json!(c.batches)), ("version_conflicts", json!(c.conflicts)), ("noops", json!(c.noops)), ("retries", json!({"bulk": 0, "search": 0}))] { v[k] = x }
            if human { v["throttled"] = json!(time(c.throttled)) }
            (v["throttled_millis"], v["requests_per_second"]) = (json!(c.throttled.as_millis() as u64), crate::fields::single(if n.is_some() && rate > 0.0 { rate / several } else { rate } as f32));
            if self.stopped() { v["canceled"] = json!("by user request") }
            let until = if self.done().is_some() { Duration::ZERO } else { until };
            if human { v["throttled_until"] = json!(time(until)) }
            v["throttled_until_millis"] = json!(until.as_millis() as u64);
            v
        };
        if let [c] = counts.as_slice() { return one(None, c) }
        let sum = |f: fn(&Counts) -> u64| counts.iter().map(f).sum();
        let mut v = one(None, &Counts { total: sum(|c| c.total), updated: sum(|c| c.updated), created: sum(|c| c.created), deleted: sum(|c| c.deleted), batches: sum(|c| c.batches), conflicts: sum(|c| c.conflicts), noops: sum(|c| c.noops), throttled: counts.iter().map(|c| c.throttled).sum() });
        v["slices"] = counts.iter().enumerate().map(|(n, c)| one(Some(n), c)).collect();
        v
    }
    fn action(&self) -> &'static str { match self.kind { Kind::Update => "indices:data/write/update/byquery", Kind::Delete => "indices:data/write/delete/byquery", Kind::Reindex => "indices:data/write/reindex" } }
    fn show(&self) -> Value {
        let ran = self.done().as_ref().map_or_else(|| self.started.elapsed(), |(_, t)| *t);
        json!({"node": NODE, "id": self.id, "type": "transport", "action": self.action(), "status": self.counted(false), "description": self.about, "start_time_in_millis": self.since, "running_time_in_nanos": ran.as_nanos() as u64, "cancellable": true, "cancelled": self.stopped(), "headers": {}})
    }
    fn answer(&self) -> Value {
        let mut v = json!({"completed": self.done().is_some(), "task": self.show()});
        if let (Some((Value::Object(done), _)), Some(v)) = (&*self.done(), v.as_object_mut()) { v.extend(done.clone()) }
        v
    }
}

impl Tasks {
    fn all(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<Task>>> { self.all.lock().unwrap_or_else(|e| e.into_inner()) }
    fn start(&self, who: &Access, job: &Job, about: String, counts: Vec<Counts>, alone: bool) -> Res<Arc<Task>> {
        let mut all = self.all();
        if alone && all.values().filter(|t| t.done().is_none()).count() >= RUNNING { return Err(EsError::new(429, "es_rejected_execution_exception", format!("{RUNNING} tasks are running already; try again when one of them is done"))) }
        let finished: Vec<u64> = all.values().filter(|t| t.done().is_some()).map(|t| t.id).collect();
        for id in finished.iter().take((finished.len() + 1).saturating_sub(REMEMBERED)) { all.remove(id); }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let task = Arc::new(Task { id, kind: job.kind, about, owner: who.key().map(str::to_string), since: chrono::Utc::now().timestamp_millis(), started: Instant::now(), cancelled: AtomicBool::new(false), pace: Mutex::new(Pace { rate: job.rate, wait: None }), sooner: Condvar::new(), counts: Mutex::new(counts), done: Mutex::new(None), finished: Condvar::new() });
        all.insert(id, task.clone());
        Ok(task)
    }
    fn get(&self, who: &Access, id: &str) -> Res<Arc<Task>> {
        let number = id.split_once(':').and_then(|(node, n)| Some((node, n.parse::<u64>().ok()?))).ok_or_else(|| EsError::bad(format!("malformed task id {id}")))?;
        self.all().get(&number.1).filter(|t| number.0 == NODE && who.owns(&t.owner)).cloned().ok_or_else(|| EsError::new(404, "resource_not_found_exception", format!("task [{id}] isn't running and hasn't stored its results")))
    }
    /// Those that are running, as Elasticsearch lists them.
    fn list(&self, which: impl Fn(&Task) -> bool) -> Value {
        let tasks: Map<String, Value> = self.all().values().filter(|t| t.done().is_none() && which(t)).map(|t| (format!("{NODE}:{}", t.id), t.show())).collect();
        if tasks.is_empty() { return json!({"nodes": {}}) }
        json!({"nodes": {NODE: {"name": NODE, "tasks": tasks}}})
    }
}

/// Reads the records of a job.
struct Reader { page: Page, body: Value }
impl Reader {
    /// Also returns how many records there are.
    fn new(job: &Job, slice: Option<(u64, u64)>) -> Res<(Self, u64)> {
        let mut page = Page::new(Paging::Scroll, slice, None);
        let mut count = job.read.clone();
        count["size"] = json!(0);
        search::search(&job.from, &count, &mut page)?;
        let total = page.total.unwrap_or(0);
        Ok((Reader { page, body: job.read.clone() }, total))
    }
    fn next(&mut self, from: &[Frozen], size: usize) -> Res<Vec<Value>> {
        self.body["size"] = json!(size);
        let mut found = search::search(from, &self.body, &mut self.page)?;
        // Elasticsearch doesn't go on without the records of an index that can't be read.
        if let Some(why) = found["_shards"]["failures"].get(0) { return Err(EsError::new(400, "search_phase_execution_exception", format!("[{}]: {}", why["index"].as_str().unwrap_or_default(), why["reason"]["reason"].as_str().unwrap_or_default()))) }
        Ok(match found["hits"]["hits"].take() { Value::Array(hits) => hits, _ => vec![] })
    }
}

/// What to read of records that are written again: their vectors too, which nobody sees unless they ask, and which would be lost.
fn with_vectors(asked: Option<&Value>) -> Value {
    let mut o = match asked { None | Some(Value::Null | Value::Bool(_)) => json!({}), Some(o @ Value::Object(_)) => o.clone(), Some(names) => json!({"includes": names}) };
    if o.get("exclude_vectors").is_none() { o["exclude_vectors"] = json!(false) }
    o
}

impl Engine {
    /// Let a script change a record that was read, and see what it's to be then. Nothing when there's nothing to do.
    fn rewritten(&self, job: &Job, by: &Changer, mut h: Value) -> Res<Option<(Value, Changed)>> {
        let text = |k: &str| h[k].as_str().map(str::to_string);
        // What it's told about versions is only of use when they're copied, or asked for.
        let version = if job.versions || job.to.as_ref().is_some_and(|d| d.version.is_some()) { h["_version"].as_i64().unwrap_or(-1) } else { -1 };
        let before = Record { index: text("_index").unwrap_or_default(), id: text("_id"), version: Some(version), routing: text("_routing"), op: Some("index".into()), source: h["_source"].take() };
        let internal = || EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: internal versioning can not be used for optimistic concurrency control. Please use `if_seq_no` and `if_primary_term` instead;");
        let r = by.change(&before)?;
        let c = Changed { index: Some(r.index).filter(|i| *i != before.index), routed: r.routing != before.routing, versioned: r.version != before.version, delete: r.op.as_deref() == Some("delete") };
        if r.op.as_deref() == Some("noop") { return Ok(None) }
        if c.versioned && let Some(v) = r.version {
            let d = job.to.as_ref().and_then(|d| d.version);
            if d.is_none() { return Err(internal()) }
            if v < 0 { return Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: illegal version value [{v}] for version type [{}];", if d == Some(true) { "EXTERNAL_GTE" } else { "EXTERNAL" }))) }
        }
        // Elasticsearch passes the version on to what's deleted, but not that it's an external one, and refuses that.
        if c.delete && r.version.is_some() && job.to.as_ref().is_some_and(|d| d.version.is_some()) { return Err(internal()) }
        if c.versioned { h["_version"] = r.version.map_or(Value::Null, |v| json!(v)) }
        if c.routed { h["_routing"] = json!(r.routing.filter(|r| !r.is_empty())) }
        if r.id.is_none() && c.delete { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: id is missing;")) }
        h["_id"] = json!(r.id.unwrap_or_else(|| self.new_id()));
        h["_source"] = r.source;
        Ok(Some((h, c)))
    }

    pub(super) fn by_query(self: &Arc<Self>, who: &Access, i: &str, update: bool, raw: &[u8], p: &Params, path: &str) -> Res<Response> {
        let own: &[&str] = if update { &["pipeline"] } else { &[] };
        p.check(path, &[&QUERY[..], own, &["refresh", "conflicts", "wait_for_completion", "routing", "scroll_size", "max_docs", "slices", "requests_per_second", "scroll", "search_timeout", "sort", "stats", "version", "from", "size", "terminate_after"]].concat())?;
        let what = if update { "_update_by_query" } else { "_delete_by_query" };
        if p.get("size").is_some() { return Err(EsError::bad("invalid parameter [size], use [max_docs] instead")) }
        for k in ["from", "terminate_after"] { if p.get(k).is_some() { return Err(EsError::unsupported(format!("[{k}] in [{what}]"))) } }
        let body = json_body(raw)?;
        let o = body.as_object().ok_or_else(|| EsError::parse("the request must be a JSON object"))?;
        for k in o.keys() {
            if k == "script" && update { continue }
            if !["query", "conflicts", "max_docs", "slice", "sort", "size", "runtime_mappings"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in [{what}]"))) }
        }
        if o.get("query").is_some_and(|q| !q.is_object()) { return Err(EsError::parse("[query] must be an object")) }
        let query = p.query()?.or(o.get("query").cloned());
        if query.is_none() && !update { invalid(&["query is missing".into()])? }
        let mut read = json!({});
        if let Some(q) = query { read["query"] = q }
        for k in ["sort", "runtime_mappings"] { if let Some(v) = o.get(k) { read[k] = v.clone() } }
        if p.get("sort").is_some() { let mut b = json!({}); p.search(&mut b)?; read["sort"] = b["sort"].take() }
        read["_source"] = if update { with_vectors(None) } else { json!(false) };
        let batch = match p.number("scroll_size")? { Some(n) => Some(n), None => whole(o.get("size"), "size")? };
        let mut job = Job { kind: if update { Kind::Update } else { Kind::Delete }, from: vec![], read, sorted: false, batch: 0, most: None, slice: None, slices: 1, rate: f64::INFINITY, proceed: false, versions: false, refresh: false, pipeline: p.get("pipeline").map(str::to_string), script: updates::of_many(o.get("script"), false)?, to: None };
        job.common(p, o, batch, o.get("slice"))?;
        // Reading as well, because the query and the numbers in the answer say something about the records.
        let of = self.reach(i, Options::new(p)?, &|n| who.to(n, Need::Write).and_then(|_| who.to(n, Need::Read)))?;
        for v in &of { v.ix.refresh()? }
        job.from = frozen(of)?;
        job.from.iter().try_for_each(|f| f.takes_batch(job.batch))?;
        job.versions = p.flag("version")?;
        self.look_up(who, &mut job.read)?;
        self.makes_sense(&job.from, &job.read)?;
        self.run(who, job, format!("{} [{i}]", if update { "update-by-query" } else { "delete-by-query" }), p)
    }

    pub(super) fn reindex(self: &Arc<Self>, who: &Access, body: &Value, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["refresh", "wait_for_completion", "require_alias", "max_docs", "slices", "requests_per_second", "scroll"])?;
        let object = |v: &Value, name: &str, known: &[&str], missing: &[&str]| -> Res<Map<String, Value>> {
            let o = v.as_object().ok_or_else(|| EsError::parse(format!("[reindex] failed to parse field [{name}]: it must be an object")))?;
            for k in o.keys() {
                if missing.contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in [_reindex]"))) }
                if !known.contains(&k.as_str()) { return Err(EsError::parse(format!("[{name}] unknown field [{k}]"))) }
            }
            Ok(o.clone())
        };
        let o = object(body, "reindex", &["source", "dest", "conflicts", "max_docs", "script"], &[])?;
        let of = |k: &str| o.get(k).cloned().unwrap_or(json!({}));
        let source = object(&of("source"), "source", &["index", "query", "size", "sort", "slice", "_source"], &["remote", "runtime_mappings"])?;
        let dest = object(&of("dest"), "dest", &["index", "op_type", "pipeline", "routing", "version_type"], &["require_alias"])?;
        let bad = |k: &str| EsError::parse(format!("[dest] {k} must be text"));
        let text = |k: &str| match dest.get(k) { None | Some(Value::Null) => Ok(None), Some(Value::String(s)) => Ok(Some(s.as_str())), Some(_) => Err(bad(k)) };
        let names: Vec<String> = match source.get("index") { None | Some(Value::Null) => vec![], Some(Value::String(s)) => s.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(), Some(Value::Array(a)) => a.iter().map(|v| v.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[source] index must be a name or a list of names"))).collect::<Res<_>>()?, _ => return Err(EsError::parse("[source] index must be a name or a list of names")) };
        let to = text("index")?.unwrap_or_default().to_string();
        let mut wrong = vec![];
        if names.is_empty() { wrong.push("use _all if you really want to copy from all existing indexes".to_string()) }
        if to.is_empty() { wrong.push("index must be specified".into()) }
        let routing = match text("routing")? { None | Some("keep") => Routing::Keep, Some("discard") => Routing::Discard, Some(r) if r.starts_with('=') => Routing::Is(r[1..].into()), Some(_) => { wrong.push("routing must be unset, [keep], [discard] or [=<some new value>]".into()); Routing::Keep } };
        let version = match text("version_type")? { None | Some("internal") => None, Some("external" | "external_gt") => Some(false), Some("external_gte") => Some(true), Some(v) => return Err(EsError::bad(format!("No version type match [{v}]"))) };
        let op = match text("op_type")? { None | Some("index") => OpType::Index, Some("create") => OpType::Create, Some(v) => return Err(EsError::bad(format!("opType must be 'create' or 'index', found: [{v}]"))) };
        if op == OpType::Create && version.is_some() { wrong.push("create operations only support internal versioning. use index instead".into()) }
        invalid(&wrong)?;
        let mut read = json!({});
        for k in ["query", "sort", "_source"] { if let Some(v) = source.get(k).filter(|v| !v.is_null()) { read[k] = v.clone() } }
        if read["_source"] == json!(false) { return Err(EsError::bad("_source:false is not supported in this context")) }
        read["_source"] = with_vectors(source.get("_source"));
        let mut job = Job { kind: Kind::Reindex, from: vec![], read, sorted: false, batch: 0, most: None, slice: None, slices: 1, rate: f64::INFINITY, proceed: false, versions: false, refresh: false, pipeline: text("pipeline")?.map(str::to_string), script: updates::of_many(o.get("script"), true)?, to: None };
        job.common(p, &o, whole(source.get("size"), "size")?, source.get("slice"))?;
        let of = self.views(who, &names.join(","), Need::Read, Options::new(p)?)?;
        // The index that it goes to, if there is one already.
        let there = if p.flag("require_alias")? || self.names().has(&to) { Some(self.target(who, &to, false, p.flag("require_alias")?)?.ix.name.clone()) } else { None };
        if let Some(to) = there.filter(|to| of.iter().any(|v| v.ix.name == *to)) { invalid(&[format!("reindex cannot write into an index its reading from [{to}]")])? }
        for v in &of { v.ix.refresh()? }
        job.from = frozen(of)?;
        job.from.iter().try_for_each(|f| f.takes_batch(job.batch))?;
        self.look_up(who, &mut job.read)?;
        self.makes_sense(&job.from, &job.read)?;
        who.to(&to, Need::Write)?;
        let about = format!("reindex from [{}] to [{to}]", names.join(", "));
        job.to = Some(Dest { index: to, op, routing, version });
        self.run(who, job, about, p)
    }

    fn run(self: &Arc<Self>, who: &Access, job: Job, about: String, p: &Params) -> Res<Response> {
        let wait = match p.get("wait_for_completion") { None => true, Some(_) => p.flag("wait_for_completion")? };
        // Before it begins: a query that's wrong is an error here, not in the answer of the task.
        let slices: Vec<Option<(u64, u64)>> = if job.slices > 1 { (0..job.slices).map(|n| Some((n, job.slices))).collect() } else { vec![job.slice] };
        let readers = slices.iter().zip(0..).map(|(slice, n)| {
            let (reader, total) = Reader::new(&job, *slice)?;
            // Each slice does its part of the most there may be.
            Ok((reader, total, job.most.map_or(u64::MAX, |m| m / job.slices + u64::from(n < m % job.slices))))
        }).collect::<Res<Vec<_>>>()?;
        let task = self.tasks.start(who, &job, about, readers.iter().map(|(_, total, most)| Counts { total: *total.min(most), ..Counts::default() }).collect(), !wait)?;
        if wait {
            let done = self.work(who, &job, readers, &task, false);
            self.tasks.all().remove(&task.id);
            let (status, v) = done?;
            return Response::with(status, v)
        }
        let (engine, who, id) = (self.clone(), who.clone(), task.id);
        std::thread::Builder::new().stack_size(crate::painless::limits::STACK).name(format!("task-{id}")).spawn(move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine.work(&who, &job, readers, &task, true))).unwrap_or_else(|_| Err(EsError::internal("the task crashed")));
            let result = match done { Ok((_, v)) => json!({"response": v}), Err(e) => json!({"error": e.body()}) };
            *task.done() = Some((result, task.started.elapsed()));
            task.finished.notify_all();
        }).map_err(EsError::internal)?;
        Response::ok(json!({"task": format!("{NODE}:{id}")}))
    }

    /// Do it all. The status is that of the worst thing that went wrong.
    fn work(&self, who: &Access, job: &Job, readers: Vec<(Reader, u64, u64)>, task: &Task, human: bool) -> Res<(u16, Value)> {
        let (mut failures, mut wrote) = (vec![], BTreeMap::new());
        for (n, (mut reader, _, mut left)) in readers.into_iter().enumerate() {
            let mut script = None;
            // Only those that were written count towards the most there may be. When fewer than a page are left to do, a
            // page is several batches, as in Elasticsearch.
            let mut page = job.batch;
            while left > 0 && failures.is_empty() && !task.stopped() {
                let whole = left.min(page as u64) as usize;
                let (mut room, mut bytes, mut hits, before, began) = (whole, 0, vec![], task.written(n), Instant::now());
                while room > 0 {
                    let more = reader.next(&job.from, if job.sorted { room } else { room.min(READ) })?;
                    if more.is_empty() { break }
                    room -= more.len();
                    if let Some(h) = more.iter().find(|h| job.kind != Kind::Delete && h.get("_source").is_none()) { return Err(EsError::bad(format!("[{}][{}] didn't store _source", h["_index"].as_str().unwrap_or_default(), h["_id"].as_str().unwrap_or_default()))) }
                    for h in &more { bytes += size(&h["_source"]) }
                    hits.extend(more);
                    if bytes >= BATCH_BYTES { self.batch(who, job, task, n, std::mem::take(&mut hits), &mut script, &mut wrote, &mut failures)?; bytes = 0 }
                }
                if room == whole { break }
                if !hits.is_empty() { self.batch(who, job, task, n, hits, &mut script, &mut wrote, &mut failures)? }
                task.count(n, |c| c.batches += 1);
                left -= task.written(n) - before;
                page = if page == whole { job.batch } else { page - whole };
                if left > 0 && failures.is_empty() { task.rest(n, began, whole - room) }
            }
        }
        if job.refresh {
            if job.to.is_none() { for f in &job.from { f.index.refresh()? } }
            for ix in wrote.into_values() { ix.refresh()? }
        }
        let mut out = json!({"took": task.started.elapsed().as_millis() as u64, "timed_out": false});
        if let (Some(out), Value::Object(counted)) = (out.as_object_mut(), task.counted(human)) { out.extend(counted) }
        let status = failures.iter().filter_map(|f| f["status"].as_u64()).max().unwrap_or(200) as u16;
        out["failures"] = Value::Array(failures);
        Ok((status, out))
    }

    /// Write some of the records.
    fn batch(&self, who: &Access, job: &Job, task: &Task, slice: usize, mut hits: Vec<Value>, script: &mut Option<Changer>, wrote: &mut BTreeMap<String, Arc<Index>>, failures: &mut Vec<Value>) -> Res<()> {
        let mut changed: Vec<Changed> = vec![];
        if let Some(s) = &job.script {
            // All of them before any is written: when it goes wrong for one, nothing happens to the others either.
            if script.is_none() { *script = Some(Changer::new(&Script::parse(s, Context::Update)?, if job.to.is_some() { Rules::Copy } else { Rules::Query })) }
            let by = script.as_ref().expect("set above");
            let mut left = vec![];
            for h in hits { if let Some(c) = self.rewritten(job, by, h)? { left.push(c) } else { task.count(slice, |c| c.noops += 1) } }
            (hits, changed) = left.into_iter().unzip();
        }
        if job.kind != Kind::Delete { (hits, changed) = self.through(who, job, task, slice, hits, changed, failures) }
        if hits.is_empty() { return Ok(()) }
        if let Some(d) = &job.to {
            let mut by_index: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for n in 0..hits.len() { by_index.entry(changed.get(n).and_then(|c| c.index.clone()).unwrap_or_else(|| d.index.clone())).or_default().push(n) }
            let mut all: Vec<Option<(Value, Option<Changed>)>> = { let mut c = changed.into_iter(); hits.into_iter().map(|h| Some((h, c.next()))).collect() };
            for (name, which) in by_index {
                let (hits, changed): (Vec<Value>, Vec<Option<Changed>>) = which.iter().filter_map(|n| all[*n].take()).unzip();
                // (To delete something doesn't make an index.)
                let create = changed.iter().any(|c| c.as_ref().is_none_or(|c| !c.delete));
                let to = if create || self.names().has(&name) { self.target(who, &name, true, false).and_then(|t| t.ix.check_open().map(|_| t)) } else { who.to(&name, Need::Write).and_then(|_| Err(EsError::no_index(&name))) };
                match to { Ok(to) => { self.write(job, task, slice, hits, changed.into_iter().flatten().collect(), &to, failures); wrote.insert(name, to.ix); } Err(e) => for h in hits { failures.push(json!({"index": name, "id": h["_id"], "cause": e.body(), "status": e.status})) } }
            }
            return Ok(())
        }
        let mut by_index: BTreeMap<&str, (Target, Vec<Value>, Vec<Changed>)> = BTreeMap::new();
        let mut changed = changed.into_iter();
        for h in hits {
            let f = job.from.iter().find(|f| h["_index"] == f.index.name.as_str()).expect("it was read from one of them");
            let to = by_index.entry(&f.index.name).or_insert_with(|| (Target { ix: f.index.clone(), alias: String::new(), routing: None }, vec![], vec![]));
            to.1.push(h);
            to.2.extend(changed.next());
        }
        for (to, hits, changed) in by_index.into_values() { self.write(job, task, slice, hits, changed, &to, failures) }
        Ok(())
    }
    /// What's left of a batch after its pipelines, if there are any. What they drop counts as done.
    #[allow(clippy::too_many_arguments)]
    fn through(&self, who: &Access, job: &Job, task: &Task, slice: usize, mut hits: Vec<Value>, mut changed: Vec<Changed>, failures: &mut Vec<Value>) -> (Vec<Value>, Vec<Changed>) {
        let deletes = |n: usize| changed.get(n).is_some_and(|c| c.delete);
        let mut coming: Vec<(usize, Coming)> = (0..hits.len()).filter(|n| !deletes(*n)).map(|n| {
            let (h, by) = (&mut hits[n], changed.get(n));
            let index = match &job.to { Some(d) => by.and_then(|c| c.index.clone()).unwrap_or_else(|| d.index.clone()), None => h["_index"].as_str().unwrap_or_default().into() };
            let own = h["_routing"].as_str().map(str::to_string);
            let routing = match job.to.as_ref().map(|d| &d.routing) { _ if by.is_some_and(|c| c.routed) => own, None | Some(Routing::Keep) => own, Some(Routing::Discard) => None, Some(Routing::Is(r)) => Some(r.clone()) };
            let version = job.to.as_ref().and_then(|d| d.version).map(|same| (h["_version"].as_u64().unwrap_or(1), same));
            let at = match version { Some((v, _)) => v as i64, None if job.to.as_ref().is_some_and(|d| d.op == OpType::Create) => -4, None => -3 };
            (n, Coming { index, id: h["_id"].as_str().map(str::to_string), routing, body: h["_source"].take(), at, version, if_seq: None, asked: job.pipeline.clone() })
        }).collect();
        let done = self.ingest(who, &mut coming.iter_mut().map(|c| &mut c.1).collect::<Vec<_>>());
        if done.iter().all(Option::is_none) { for (n, c) in coming { hits[n]["_source"] = c.body } return (hits, changed) }
        changed.resize_with(hits.len(), Changed::default);
        let mut gone = std::collections::HashSet::new();
        for ((n, c), done) in coming.into_iter().zip(done) {
            let (h, by) = (&mut hits[n], &mut changed[n]);
            let done = match done {
                Some(Ok(true)) if job.to.is_none() && h["_index"] != c.index.as_str() => Err(EsError::unsupported("a pipeline that moves records to another index in [_update_by_query]; use [_reindex]")),
                Some(Ok(true)) if c.if_seq.is_some() => Err(EsError::unsupported("a pipeline that sets [_if_seq_no] when it's for many records")),
                Some(Ok(kept)) => Ok(kept), None => Ok(true), Some(Err(e)) => Err(e),
            };
            match done {
                Ok(true) => {
                    h["_source"] = c.body;
                    h["_id"] = json!(c.id.unwrap_or_else(|| self.new_id()));
                    (by.routed, h["_routing"]) = (true, json!(c.routing));
                    if job.to.is_some() { by.index = Some(c.index) }
                    if let Some((v, _)) = c.version { h["_version"] = json!(v) }
                }
                Ok(false) => { task.count(slice, |c| c.updated += 1); gone.insert(n); }
                Err(e) => { failures.push(json!({"index": c.index, "id": h["_id"], "cause": e.body(), "status": e.status})); gone.insert(n); }
            }
        }
        hits.into_iter().zip(changed).enumerate().filter(|(n, _)| !gone.contains(n)).map(|(_, x)| x).unzip()
    }
    /// The part of a batch that goes to one index.
    fn write(&self, job: &Job, task: &Task, slice: usize, hits: Vec<Value>, changed: Vec<Changed>, to: &Target, failures: &mut Vec<Value>) {
        let (ix, name) = (&to.ix, to.ix.name.as_str());
        let mut failed = |id: &Value, e: EsError| {
            let conflict = e.kind == "version_conflict_engine_exception";
            if conflict { task.count(slice, |c| c.conflicts += 1) }
            if !(conflict && job.proceed) { failures.push(json!({"index": name, "id": id, "cause": e.body(), "status": e.status})) }
        };
        let mut w = match ix.begin() { Ok(w) => w, Err(e) => { for h in &hits { failed(&h["_id"], e.clone()) } return } };
        for (n, h) in hits.iter().enumerate() {
            let (id, own) = (h["_id"].as_str().unwrap_or_default(), h["_routing"].as_str());
            let as_it_was = || How { routing: own, if_seq: h["_seq_no"].as_u64().map(|s| (s, 1)), ..How::default() };
            let by = changed.get(n);
            let gone = by.is_some_and(|c| c.delete);
            let done = match &job.to {
                None if job.kind == Kind::Delete || gone => w.delete(id, How { routing: own.or(Some("")), ..as_it_was() }),
                None => w.put(id, &h["_source"], OpType::Index, as_it_was()),
                Some(d) => to.routed(match &d.routing { _ if by.is_some_and(|c| c.routed) => own, Routing::Keep => own, Routing::Discard => None, Routing::Is(r) => Some(r) }).and_then(|routing| {
                    let version = d.version.filter(|_| !by.is_some_and(|c| c.versioned) || h["_version"].is_u64()).map(|same| (h["_version"].as_u64().unwrap_or(1), same));
                    if gone { w.delete(id, How { routing, if_seq: None, version }) } else { w.put(id, &h["_source"], d.op, How { routing, if_seq: None, version }) }
                }),
            };
            match done { Ok(w) => task.count(slice, |c| match w.result { "created" => c.created += 1, "deleted" | "not_found" => c.deleted += 1, _ => c.updated += 1 }), Err(e) => failed(&h["_id"], e) }
        }
        if let Err(e) = w.finish(false) { failed(&Value::Null, e) }
    }

    /// Have a job that's running go faster or slower.
    pub(super) fn rethrottle(&self, id: &str, r: &Request, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["requests_per_second"])?;
        let rate = rate(p)?.ok_or_else(|| EsError::bad("requests_per_second is a required parameter"))?;
        let task = self.tasks.get(&r.who, id)?;
        task.set_pace(rate);
        Response::ok(self.tasks.list(|t| t.id == task.id))
    }

    pub(super) fn task(&self, m: &str, rest: &[&str], r: &Request, p: &Params, path: &str) -> Res<Response> {
        match (m, rest) {
            ("GET", []) => {
                p.check(path, &["actions", "detailed", "group_by", "nodes", "wait_for_completion", "parent_task_id"])?;
                for k in ["group_by", "nodes", "parent_task_id"] { if p.get(k).is_some_and(|v| k != "group_by" || v != "nodes") { return Err(EsError::unsupported(format!("[{k}] in [_tasks]"))) } }
                if p.flag("wait_for_completion")? { return Err(EsError::unsupported("[wait_for_completion] for a list of tasks; ask for one of them")) }
                let actions = p.list("actions");
                Response::ok(self.tasks.list(|t| r.who.owns(&t.owner) && (actions.is_empty() || actions.iter().any(|a| search::glob(a, t.action())))))
            }
            ("GET", [id]) => {
                p.check(path, &["wait_for_completion"])?;
                let task = self.tasks.get(&r.who, id)?;
                if p.flag("wait_for_completion")? {
                    let most = p.get("timeout").map_or(Ok(Duration::from_secs(30)), |t| contexts::time("timeout", t))?;
                    let (done, _) = task.finished.wait_timeout_while(task.done(), most, |d| d.is_none()).unwrap_or_else(|e| e.into_inner());
                    if done.is_none() { return Err(EsError::new(500, "timeout_exception", format!("Timed out waiting for completion of task [{id}]"))) }
                }
                Response::ok(task.answer())
            }
            ("POST", [id, "_cancel"]) => {
                p.check(path, &["wait_for_completion"])?;
                let task = self.tasks.get(&r.who, id)?;
                if task.done().is_some() { return Err(EsError::new(404, "resource_not_found_exception", format!("task [{id}] is not running"))) }
                task.cancelled.store(true, Ordering::Relaxed);
                drop(task.pace());
                task.sooner.notify_all();
                if p.flag("wait_for_completion")? { drop(task.finished.wait_timeout_while(task.done(), Duration::from_secs(60), |d| d.is_none())) }
                Response::ok(self.tasks.list(|t| t.id == task.id))
            }
            _ => Err(EsError::unsupported(format!("{m} {path}"))),
        }
    }
}

impl Job {
    /// What all three have.
    fn common(&mut self, p: &Params, o: &Map<String, Value>, batch: Option<u64>, slice: Option<&Value>) -> Res<()> {
        self.batch = batch.unwrap_or(BATCH as u64) as usize;
        if self.batch == 0 { invalid(&["[size] cannot be [0] in a scroll context".into()])? }
        self.refresh = p.refresh()?;
        self.proceed = match p.get("conflicts").or(o.get("conflicts").map(|c| c.as_str().unwrap_or_default())) { None | Some("abort") => false, Some("proceed") => true, Some(x) => return Err(EsError::bad(format!("conflicts may only be \"proceed\" or \"abort\" but was [{x}]"))) };
        self.rate = rate(p)?.unwrap_or(f64::INFINITY);
        self.slices = match p.get("slices") { None | Some("auto") => 1, Some(n) => n.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| EsError::bad(format!("[slices] must be a positive integer or the string \"auto\", but was [{n}]")))? };
        if self.slices > 1024 { return Err(EsError::bad(format!("The number of slices [{}] is too large. It must be less than [1024]. This limit can be set by changing the [index.max_slices_per_scroll] index level setting.", self.slices))) }
        self.slice = slice.filter(|s| !s.is_null()).map(contexts::slice).transpose()?;
        if self.slice.is_some() && self.slices > 1 { invalid(&["can't specify both manual and automatic slicing at the same time".into()])? }
        let here = whole(o.get("max_docs"), "max_docs")?;
        self.most = match (p.number("max_docs")?, here) { (Some(a), Some(b)) if a != b => return Err(EsError::bad(format!("[max_docs] set to two different values [{a}] and [{b}]"))), (a, b) => a.or(b) };
        if self.most.is_some_and(|m| m < self.slices) { return Err(EsError::bad("[max_docs] should be >= [slices]")) }
        (self.read["version"], self.read["seq_no_primary_term"]) = (json!(true), json!(true));
        // Sorted, every page looks at all of the records again. In the order they're stored it goes on where the last one ended.
        self.sorted = ![Value::Null, json!("_doc"), json!(["_doc"])].contains(&self.read["sort"]);
        if !self.sorted { self.read["sort"] = json!(["_doc"]) }
        Ok(())
    }
}
fn whole(v: Option<&Value>, name: &str) -> Res<Option<u64>> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok(None) };
    let n = v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("failed to parse field [{name}]: it must be a whole number")))?;
    if n < 0 { return Err(EsError::bad(format!("[{name}] parameter cannot be negative, found [{n}]"))) }
    Ok(Some(n as u64))
}
/// About how large a value is in memory.
fn size(v: &Value) -> usize {
    16 + match v { Value::String(s) => s.len(), Value::Array(a) => a.iter().map(size).sum(), Value::Object(o) => o.iter().map(|(k, v)| k.len() + 16 + size(v)).sum(), _ => 0 }
}
