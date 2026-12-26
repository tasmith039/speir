//! What a request asks about Elasticsearch itself: `_cluster/settings`, `_cluster/health` and the tables of `_cat`.
use super::*;
use crate::index::write_atomically;
use crate::search::glob;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

/// How many buckets an answer can have.
pub static MOST_BUCKETS: AtomicUsize = AtomicUsize::new(65_536);

/// Settings of the whole cluster: those that stay, and those that are gone after a restart.
#[derive(Clone, Default)]
pub struct Settings { persistent: BTreeMap<String, String>, transient: BTreeMap<String, String> }

/// Those that are about several nodes, disks and shards, or about how much Elasticsearch writes to its log.
const HARMLESS_THERE: [&str; 7] = ["cluster.routing.*", "cluster.max_shards_per_node*", "cluster.info.update.*", "indices.recovery.*", "logger.*", "cluster.no_master_block", "search.aggs.rewrite_to_filter_by_filter"];

/// Which indexes writing to them makes.
enum Makes { All, None, These(Vec<(bool, String)>) }
impl Makes {
    fn parse(s: &str) -> Res<Self> {
        match s { "true" => return Ok(Makes::All), "false" => return Ok(Makes::None), _ => {} }
        let bad = |why: &str| EsError::bad(format!("Can't parse [{s}] for setting [action.auto_create_index] must be either [true, false, or a comma separated list of index patterns]{why}"));
        s.split(',').map(str::trim).filter(|p| !p.is_empty()).map(|p| match p.split_at_checked(1) { Some(("+", "")) => Err(bad(", must contain an index name after [+]")), Some(("-", "")) => Err(bad(", must contain an index name after [-]")), Some(("+", rest)) => Ok((true, rest.into())), Some(("-", rest)) => Ok((false, rest.into())), _ => Ok((true, p.into())) }).collect::<Res<_>>().map(Makes::These)
    }
}

impl Settings {
    pub fn load(root: &std::path::Path) -> Res<Self> {
        let path = root.join("_cluster.json");
        let saved: Value = if path.exists() { crate::json::own(&std::fs::read(&path)?).map_err(|e| EsError::internal(format!("[_cluster.json] can't be read: {e}")))? } else { json!({}) };
        let s = Settings { persistent: saved["settings"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(), transient: BTreeMap::new() };
        s.apply();
        Ok(s)
    }
    fn save(&self, root: &std::path::Path) -> Res<()> { Ok(write_atomically(&root.join("_cluster.json"), &serde_json::to_vec(&json!({"format": 1, "settings": self.persistent})).map_err(EsError::internal)?)?) }
    fn get(&self, k: &str) -> Option<&str> { self.transient.get(k).or_else(|| self.persistent.get(k)).map(String::as_str) }
    pub fn is(&self, k: &str, usual: bool) -> bool { self.get(k).map_or(usual, |v| v == "true") }
    fn apply(&self) { MOST_BUCKETS.store(self.get("search.max_buckets").and_then(|v| v.parse().ok()).unwrap_or(65_536), Ordering::Relaxed) }
    /// Whether writing to an index that isn't there makes it.
    pub fn may_make(&self, name: &str) -> Res<()> {
        let Some(s) = self.get("action.auto_create_index") else { return Ok(()) };
        let not = |why: String| { let mut e = EsError::no_index(name); e.reason = format!("no such index [{name}] and {why}"); Err(e) };
        match Makes::parse(s)? {
            Makes::All => Ok(()),
            Makes::None => not("[action.auto_create_index] is [false]".into()),
            Makes::These(l) => match l.iter().find(|(_, p)| glob(p, name)) { Some((true, _)) => Ok(()), Some((_, p)) => not(format!("[action.auto_create_index] contains [-{p}] which forbids automatic creation of the index")), None => not(format!("[action.auto_create_index] ([{s}]) doesn't match")) },
        }
    }
    /// Whether a setting can have a value.
    fn check(k: &str, v: &str) -> Res<()> {
        match k {
            "search.max_buckets" => match v.parse::<i64>() { Ok(n) if (0..=i64::from(i32::MAX)).contains(&n) => Ok(()), Ok(n) if n < 0 => Err(EsError::bad(format!("Failed to parse value [{v}] for setting [{k}] must be >= 0"))), _ => Err(EsError::bad(format!("Failed to parse value [{v}] for setting [{k}]"))) },
            "action.auto_create_index" => Makes::parse(v).map(|_| ()),
            "action.destructive_requires_name" | "search.default_allow_partial_results" | "search.allow_expensive_queries" if !["true", "false"].contains(&v) => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))),
            "action.destructive_requires_name" | "search.default_allow_partial_results" => Ok(()),
            "search.allow_expensive_queries" if v == "true" => Ok(()),
            _ if HARMLESS_THERE.iter().any(|h| glob(h, k)) => Ok(()),
            _ => Err(EsError::unsupported(format!("the cluster setting [{k}]{}", if k.starts_with("search.allow") { " as [false]" } else { "" }))),
        }
    }
    fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, Option<String>)>) {
        match v {
            Value::Object(o) => for (k, v) in o { Self::flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, v, out) },
            Value::Null => out.push((prefix.into(), None)),
            Value::Array(a) => out.push((prefix.into(), Some(a.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).collect::<Vec<_>>().join(",")))),
            v => out.push((prefix.into(), Some(v.as_str().map_or_else(|| v.to_string(), str::to_string)))),
        }
    }
}
fn shown<'a>(s: impl Iterator<Item = (&'a String, &'a String)>, flat: bool) -> Value {
    if flat { return s.map(|(k, v)| (k.clone(), json!(v))).collect::<Map<_, _>>().into() }
    let all: Value = s.map(|(k, v)| (k.clone(), json!(v))).collect::<Map<_, _>>().into();
    templates::nested(&all)["index"].take()
}

/// What a cell of a table has.
#[derive(Clone)]
pub enum Cell { None, Text(String), Number(i64), Size(u64) }
impl From<&str> for Cell { fn from(s: &str) -> Self { Cell::Text(s.into()) } }
impl From<String> for Cell { fn from(s: String) -> Self { Cell::Text(s) } }
/// A column: its name, the other names it goes by, what it's about, whether its cells are to the right, and whether it's only there when it's asked for.
pub struct Column(pub &'static str, pub &'static str, pub &'static str, pub bool, pub bool);
/// What `_cat` shows, as text or as JSON.
pub struct Table { pub columns: &'static [Column], pub rows: Vec<Vec<Cell>> }

impl Cell {
    /// `unit`: what `bytes` says.
    fn shown(&self, unit: Option<u64>) -> Option<String> {
        const UNITS: [(&str, u64); 5] = [("pb", 1 << 50), ("tb", 1 << 40), ("gb", 1 << 30), ("mb", 1 << 20), ("kb", 1 << 10)];
        Some(match self {
            Cell::None => return None, Cell::Text(s) => s.clone(), Cell::Number(n) => n.to_string(),
            Cell::Size(n) => match (unit, UNITS.iter().find(|(_, of)| n >= of)) { (Some(u), _) => (n / u).to_string(), (_, None) => format!("{n}b"), (_, Some((name, of))) => { let tenths = (*n as f64 / *of as f64 * 10.0) as u64; if tenths % 10 == 0 { format!("{}{name}", tenths / 10) } else { format!("{}.{}{name}", tenths / 10, tenths % 10) } } },
        })
    }
    /// Those without anything come first.
    fn before(&self, other: &Cell) -> std::cmp::Ordering {
        let rank = |c: &Cell| u8::from(!matches!(c, Cell::None));
        match (self, other) { (Cell::Text(a), Cell::Text(b)) => a.cmp(b), (Cell::Number(a), Cell::Number(b)) => a.cmp(b), (Cell::Size(a), Cell::Size(b)) => a.cmp(b), (a, b) => rank(a).cmp(&rank(b)) }
    }
}

impl Table {
    fn column(&self, name: &str) -> Option<usize> { self.columns.iter().position(|c| c.0 == name).or_else(|| self.columns.iter().position(|c| c.1.split(',').any(|a| a == name))) }
    /// `also`: the parameters that this one has.
    pub(super) fn answer(mut self, p: &Params, path: &str, also: &[&str]) -> Res<Response> {
        p.check(path, &[&["format", "v", "bytes", "h", "s", "local", "help", "time"][..], also].concat())?;
        let pad = |s: &str, n: usize, right: bool| { let room = " ".repeat(n.saturating_sub(s.chars().count())); if right { room + s } else { s.to_string() + &room } };
        if p.flag("help")? {
            let wide = |f: fn(&Column) -> &str| self.columns.iter().map(|c| f(c).chars().count()).max().unwrap_or(0);
            let (a, b, c) = (wide(|c| c.0), wide(|c| c.1), wide(|c| c.2));
            return Ok(Response { status: 200, body: Body::Text(self.columns.iter().map(|x| format!("{} | {} | {}\n", pad(x.0, a, false), pad(x.1, b, false), pad(x.2, c, false))).collect()) })
        }
        let unit = match p.get("bytes") { None => None, Some(u) => Some(match u { "b" => 1, "kb" => 1 << 10, "mb" => 1 << 20, "gb" => 1 << 30, "tb" => 1 << 40, "pb" => 1 << 50, u => return Err(EsError::bad(format!("failed to parse setting [bytes] with value [{u}] as a size in bytes: unit is missing or unrecognized"))) }) };
        for s in p.list("s").iter().rev() {
            let (name, desc) = match s.split_once(':') { Some((n, "desc")) => (n, true), Some((n, "asc")) => (n, false), _ => (*s, false) };
            let at = self.column(name).ok_or_else(|| EsError::new(500, "unsupported_operation_exception", format!("Unable to sort by unknown sort key `{name}`")))?;
            self.rows.sort_by(|a, b| { let o = a[at].before(&b[at]); if desc { o.reverse() } else { o } });
        }
        // Each with the name it's shown by, which is the one that was asked for.
        let wanted = p.list("h");
        let mut show: Vec<(usize, String)> = vec![];
        for h in &wanted {
            if h.contains('*') { show.extend(self.columns.iter().enumerate().filter(|(_, c)| glob(h, c.0)).map(|(n, c)| (n, c.0.into()))); continue }
            show.push((self.column(h).ok_or_else(|| EsError::unsupported(format!("the column [{h}] in [{path}]; it has {}", self.columns.iter().map(|c| c.0).collect::<Vec<_>>().join(", "))))?, h.to_string()));
        }
        if wanted.is_empty() { show = self.columns.iter().enumerate().filter(|(_, c)| !c.4).map(|(n, c)| (n, c.0.into())).collect() }
        match p.get("format") {
            Some("json") => return Response::ok(self.rows.iter().map(|r| Value::Object(show.iter().map(|(n, name)| (name.clone(), json!(r[*n].shown(unit)))).collect())).collect()),
            None | Some("text" | "txt") => {}
            Some(f) => return Err(EsError::unsupported(format!("[format: {f}] in [_cat]; it has text and json"))),
        }
        let head = p.get("v").is_some_and(|v| v != "false");
        let rows: Vec<Vec<String>> = head.then(|| show.iter().map(|(_, n)| n.clone()).collect()).into_iter().chain(self.rows.iter().map(|r| show.iter().map(|(n, _)| r[*n].shown(unit).unwrap_or_default()).collect())).collect();
        let wide: Vec<usize> = (0..show.len()).map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0)).collect();
        let mut text = String::new();
        for r in &rows {
            for (i, cell) in r.iter().enumerate() {
                let (last, right) = (i + 1 == r.len(), self.columns[show[i].0].3);
                // Nothing comes after the last one, so it isn't filled up.
                if last && !right { text += cell } else { text += &pad(cell, wide[i], right) }
                if !last { text.push(' ') }
            }
            text.push('\n');
        }
        Ok(Response { status: 200, body: Body::Text(text) })
    }
}

const INDICES: [Column; 13] = [
    Column("health", "h", "current health status", false, false), Column("status", "s", "open/close status", false, false), Column("index", "i,idx", "index name", false, false), Column("uuid", "id,uuid", "index uuid", false, false),
    Column("pri", "p,shards.primary,shardsPrimary", "number of primary shards", true, false), Column("rep", "r,shards.replica,shardsReplica", "number of replica shards", true, false), Column("docs.count", "dc,docsCount", "available docs", true, false), Column("docs.deleted", "dd,docsDeleted", "deleted docs", true, false),
    Column("creation.date", "cd", "index creation date (millisecond value)", false, true), Column("creation.date.string", "cds", "index creation date (as string)", false, true),
    Column("store.size", "ss,storeSize", "store size of primaries & replicas", true, false), Column("pri.store.size", "", "store size of primaries", true, false), Column("dataset.size", "", "total size of dataset", true, false),
];
const COUNT: [Column; 3] = [Column("epoch", "t,time", "seconds since 1970-01-01 00:00:00", false, false), Column("timestamp", "ts,hms,hhmmss", "time in HH:MM:SS", false, false), Column("count", "dc,docs.count,docsCount", "the document count", false, false)];
const HEALTH: [Column; 15] = [
    Column("epoch", "t,time", "seconds since 1970-01-01 00:00:00", false, false), Column("timestamp", "ts,hms,hhmmss", "time in HH:MM:SS", false, false), Column("cluster", "cl", "cluster name", false, false), Column("status", "st", "health status", false, false),
    Column("node.total", "nt,nodeTotal", "total number of nodes", true, false), Column("node.data", "nd,nodeData", "number of nodes that can store data", true, false), Column("shards", "t,sh,shards.total,shardsTotal", "total number of shards", true, false), Column("pri", "p,shards.primary,shardsPrimary", "number of primary shards", true, false),
    Column("relo", "r,shards.relocating,shardsRelocating", "number of relocating nodes", true, false), Column("init", "i,shards.initializing,shardsInitializing", "number of initializing nodes", true, false), Column("unassign", "u,shards.unassigned,shardsUnassigned", "number of unassigned shards", true, false), Column("unassign.pri", "up,shards.unassigned.primary,shardsUnassignedPrimary", "number of unassigned primary shards", true, false),
    Column("pending_tasks", "pt,pendingTasks", "number of pending tasks", true, false), Column("max_task_wait_time", "mtwt,maxTaskWaitTime", "wait time of longest task pending", true, false), Column("active_shards_percent", "asp,activeShardsPercent", "active number of shards in percent", true, false),
];

/// When an index was created, which its uuid begins with.
pub fn created(uuid: &str) -> Option<i64> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(uuid).ok()?;
    Some(bytes.get(..7)?.iter().fold(0_i64, |n, b| n << 8 | i64::from(*b)) / 1000)
}

impl Engine {
    pub fn cluster(&self) -> std::sync::RwLockReadGuard<'_, Settings> { self.cluster.read().unwrap_or_else(|e| e.into_inner()) }

    pub(super) fn cluster_settings(&self, m: &str, r: &Request, p: &Params, path: &str) -> Res<Response> {
        r.who.everything("use the cluster's settings")?;
        p.check(path, &["flat_settings", "include_defaults"])?;
        if p.flag("include_defaults")? { return Err(EsError::unsupported("[include_defaults]")) }
        let flat = p.flag("flat_settings")?;
        if m == "GET" { let s = self.cluster(); return Response::ok(json!({"persistent": shown(s.persistent.iter(), flat), "transient": shown(s.transient.iter(), flat)})) }
        let body = need_body(&r.body)?;
        let o = body.as_object().ok_or_else(|| EsError::parse("the settings must be a JSON object"))?;
        if let Some(k) = o.keys().find(|k| !["persistent", "transient"].contains(&k.as_str())) { return Err(EsError::parse(format!("[cluster_update_settings_request] unknown field [{k}]"))) }
        let mut now = self.cluster.write().unwrap_or_else(|e| e.into_inner());
        let (mut new, mut out) = (now.clone(), json!({"acknowledged": true}));
        let mut any = false;
        for part in ["persistent", "transient"] {
            let mut asked = vec![];
            if let Some(v) = o.get(part).filter(|v| !v.is_null()) { if !v.is_object() { return Err(EsError::parse(format!("[{part}] must be an object"))) } Settings::flatten("", v, &mut asked) }
            any |= !asked.is_empty();
            let mut set = BTreeMap::new();
            let of = if part == "persistent" { &mut new.persistent } else { &mut new.transient };
            for (k, v) in asked {
                match v {
                    Some(v) => { Settings::check(&k, &v)?; of.insert(k.clone(), v.clone()); set.insert(k, v); }
                    None => of.retain(|n, _| *n != k && !(k.contains('*') && glob(&k, n))),
                }
            }
            out[part] = shown(set.iter(), flat);
        }
        if !any { return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: no settings to update;")) }
        new.save(&self.root)?;
        new.apply();
        *now = new;
        Response::ok(out)
    }

    pub(super) fn health(&self, who: &Access, expression: &str, p: &Params, path: &str) -> Res<Response> {
        p.check(path, &["wait_for_status", "wait_for_no_relocating_shards", "wait_for_no_initializing_shards", "wait_for_nodes", "wait_for_events", "level", "local"])?;
        let level = match p.get("level") { None | Some("cluster") => 0, Some("indices") => 1, Some("shards") => 2, Some(l) => return Err(EsError::bad(format!("level parameter must be one of [cluster] or [indices] or [shards] but was [{l}]"))) };
        if let Some(s) = p.get("wait_for_status").filter(|s| !["green", "yellow", "red"].contains(&s.to_lowercase().as_str())) { return Err(EsError::bad(format!("unknown cluster health status [{s}]"))) }
        // Everything there is is ready. An index that isn't there yet can still turn up.
        let (started, most) = (Instant::now(), p.get("timeout").map_or(Ok(Duration::from_secs(30)), |t| contexts::time("timeout", t))?);
        let of = loop {
            match self.views(who, expression, Need::Monitor, Options::new(p)?.with_closed(p).with_hidden(p)) {
                Ok(v) => break Some(v),
                Err(e) if e.status == 404 && started.elapsed() < most => std::thread::sleep(Duration::from_millis(20).min(most)),
                Err(e) if e.status == 404 => break None,
                Err(e) => return Err(e),
            }
        };
        let (late, of) = (of.is_none(), of.unwrap_or_default());
        let n = of.len();
        let mut out = json!({"cluster_name": "speir", "status": if late { "red" } else { "green" }, "timed_out": late, "number_of_nodes": 1, "number_of_data_nodes": 1, "active_primary_shards": n, "active_shards": n, "relocating_shards": 0, "initializing_shards": 0, "unassigned_shards": 0, "unassigned_primary_shards": 0, "delayed_unassigned_shards": 0, "number_of_pending_tasks": 0, "number_of_in_flight_fetch": 0, "task_max_waiting_in_queue_millis": 0, "active_shards_percent_as_number": 100.0});
        if level > 0 {
            out["indices"] = of.iter().map(|v| {
                let mut one = json!({"status": "green", "number_of_shards": 1, "number_of_replicas": 0, "active_primary_shards": 1, "active_shards": 1, "relocating_shards": 0, "initializing_shards": 0, "unassigned_shards": 0, "unassigned_primary_shards": 0});
                if level > 1 { one["shards"] = json!({"0": {"status": "green", "primary_active": true, "active_shards": 1, "relocating_shards": 0, "initializing_shards": 0, "unassigned_shards": 0, "unassigned_primary_shards": 0}}) }
                (v.ix.name.clone(), one)
            }).collect::<Map<_, _>>().into();
        }
        Response::with(if late { 408 } else { 200 }, out)
    }

    pub(super) fn cat(&self, who: &Access, what: &str, name: Option<&str>, p: &Params, path: &str) -> Res<Response> {
        let now = || { let t = chrono::Utc::now(); [Cell::Number(t.timestamp()), t.format("%H:%M:%S").to_string().into()] };
        match what {
            "indices" => {
                if let Some(h) = p.get("health").filter(|h| !["green", "yellow", "red"].contains(&h.to_lowercase().as_str())) { return Err(EsError::bad(format!("unknown cluster health status [{h}]"))) }
                let mut of = self.views(who, name.unwrap_or("_all"), Need::Monitor, Options::new(p)?.with_closed(p))?;
                if p.get("health").is_some_and(|h| !h.eq_ignore_ascii_case("green")) { of.clear() }
                let rows = of.iter().map(|v| {
                    let i = &v.ix;
                    let closed = i.is_closed();
                    let sizes = if closed { [Cell::None, Cell::None, Cell::None, Cell::None, Cell::None] } else {
                        let (s, size) = (i.searcher(), i.size_bytes());
                        let deleted: i64 = s.segment_readers().iter().map(|r| i64::from(r.num_deleted_docs())).sum();
                        [Cell::Number(s.num_docs() as i64), Cell::Number(deleted), Cell::Size(size), Cell::Size(size), Cell::Size(size)]
                    };
                    let made = created(&i.uuid);
                    let when = made.and_then(chrono::DateTime::from_timestamp_millis).map_or(Cell::None, |t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string().into());
                    let [count, deleted, all, pri, data] = sizes;
                    vec!["green".into(), if closed { "close" } else { "open" }.into(), i.name.clone().into(), i.uuid.clone().into(), Cell::Number(1), Cell::Number(0), count, deleted, made.map_or(Cell::None, Cell::Number), when, all, pri, data]
                }).collect();
                Table { columns: &INDICES, rows }.answer(p, path, &["health", "pri", "include_unloaded_segments"])
            }
            "count" => {
                let of = frozen(self.views(who, name.unwrap_or("_all"), Need::Read, Options::new(p)?)?)?;
                let [epoch, time] = now();
                Table { columns: &COUNT, rows: vec![vec![epoch, time, Cell::Text(search::count(&of, None)?["count"].to_string())]] }.answer(p, path, &[])
            }
            "health" if name.is_none() => {
                r_everything(who)?;
                let n = Cell::Number(self.each().len() as i64);
                let [epoch, time] = now();
                let row = vec![epoch, time, "speir".into(), "green".into(), Cell::Number(1), Cell::Number(1), n.clone(), n, Cell::Number(0), Cell::Number(0), Cell::Number(0), Cell::Number(0), Cell::Number(0), "-".into(), "100.0%".into()];
                Table { columns: &HEALTH, rows: vec![row] }.answer(p, path, &["ts"])
            }
            "aliases" => self.cat_aliases(who, name, p, path),
            "templates" => self.cat_templates(who, name, p, path),
            _ => Err(EsError::unsupported(format!("GET {path}"))),
        }
    }
}
fn r_everything(who: &Access) -> Res<()> { who.everything("see the cluster's health") }
