//! Aggregations. Each works on the list of matching records, so nested ones are the same code on a smaller list,
//! and every count is exact, over several indexes too.
use crate::docs::Docs;
use crate::error::{EsError, Res};
use crate::painless::limits::{STACK, Until};
use crate::query::Ctx;
use crate::runtime::Maker;
use crate::scripts::{Runner, Script};
use crate::search::{Counted, Matches};
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};
pub use values::Col;
pub use worked::{As, Making};
pub use values::record_of;

mod buckets;
mod composite;
mod ips;
mod metrics;
pub use metrics::Sum;
mod places;
mod pipeline;
mod scripted;
mod tally;
mod terms;
mod values;
mod worked;

/// In a whole answer, with those inside others. Without a limit one request could use up all the memory.
fn most_buckets() -> usize { crate::api::cluster::MOST_BUCKETS.load(std::sync::atomic::Ordering::Relaxed) }
const METRICS: [&str; 20] = ["geo_bounds", "geo_centroid", "avg", "min", "max", "sum", "stats", "value_count", "cardinality", "extended_stats", "percentiles", "percentile_ranks", "median_absolute_deviation", "boxplot", "weighted_avg", "string_stats", "top_metrics", "top_hits", "matrix_stats", "rate"];

/// Which of an index's columns: its slot, and the nested field whose objects it's read for.
type Which = (usize, String, Option<String>);
/// The indexes whose records are counted, and which of all the segments are each one's.
pub struct Over<'a> {
    of: Vec<Counted<'a>>, ctxs: Vec<&'a Ctx<'a>>, spans: Vec<Range<usize>>,
    /// Whether names say what each aggregation is, as in `avg#price`.
    typed: bool,
    /// How many buckets the answer has so far.
    buckets: Cell<usize>,
    columns: RefCell<HashMap<Which, Vec<Rc<Col>>>>,
    objects: RefCell<HashMap<String, Vec<Rc<Vec<u32>>>>>,
    /// For each object of a nested field, the one it's in, by those two fields.
    around: RefCell<HashMap<(String, String), Vec<Rc<Vec<u32>>>>>,
    everything: [RefCell<Option<Rc<Matches>>>; 2],
    backgrounds: RefCell<HashMap<String, Rc<terms::Background>>>,
    /// The scripts in the request, and what runs them: by their text, segment and nested field.
    scripts: RefCell<HashMap<String, Script>>, runners: RefCell<HashMap<(String, usize, Option<String>), Rc<Runner>>>,
    /// What makes the runtime fields, by their name and segment.
    makers: RefCell<HashMap<(String, usize), Rc<Maker>>>,
}
/// What is being counted.
pub enum Level { Records,
    /// The objects of a nested field. `first` has the number of each record's first one, in each segment.
    Objects { path: String, first: Vec<Rc<Vec<u32>>> },
}
impl Level { pub fn path(&self) -> Option<&str> { match self { Level::Records => None, Level::Objects { path, .. } => Some(path) } } }

impl<'a> Over<'a> {
    pub fn new(of: Vec<Counted<'a>>, typed: bool) -> Self {
        let mut end = 0;
        let ctxs: Vec<&'a Ctx<'a>> = of.iter().map(|c| c.ctx).collect();
        let spans = ctxs.iter().map(|c| { let from = end; end += c.searcher.segment_readers().len(); from..end }).collect();
        Over { of, ctxs, spans, typed, buckets: Cell::new(0), columns: RefCell::default(), objects: RefCell::default(), around: RefCell::default(), everything: Default::default(), backgrounds: RefCell::default(), scripts: RefCell::default(), makers: RefCell::default(), runners: RefCell::default() }
    }
    fn several(&self) -> bool { self.ctxs.len() > 1 }
    /// Something for each index. An error says which one it's from.
    fn each<T>(&self, mut f: impl FnMut(&'a Ctx<'a>) -> Res<T>) -> Res<Vec<T>> { self.ctxs.iter().map(|c| f(c).map_err(|e| if self.ctxs.len() > 1 { e.of(&c.index.name) } else { e })).collect() }
    /// The indexes that have any of these records.
    fn having(&self, docs: &Matches) -> Vec<bool> { self.spans.iter().map(|s| docs[s.clone()].iter().any(|d| d.len() > 0)).collect() }
    fn count_buckets(&self, more: usize) -> Res<()> {
        self.buckets.set(self.buckets.get() + more);
        let most = most_buckets();
        if self.buckets.get() > most { return Err(EsError::new(400, "too_many_buckets_exception", format!("Trying to create too many buckets. Must be less than or equal to: [{most}]. This limit can be set by changing the [search.max_buckets] cluster level setting."))) }
        Ok(())
    }
    /// Every record that whoever asks may see, whatever the query is. `filtered` is for only those that an alias stands for.
    fn everything(&self, filtered: bool) -> Res<Rc<Matches>> {
        let known = &self.everything[filtered as usize];
        if let Some(e) = &*known.borrow() { return Ok(e.clone()) }
        let mut all = vec![];
        for c in &self.of { all.extend(c.everything(filtered)?) }
        let all = Rc::new(all);
        known.replace(Some(all.clone()));
        Ok(all)
    }
    /// The number of each record's first object, in a nested field.
    fn first_objects(&self, path: &str) -> Res<Vec<Rc<Vec<u32>>>> {
        if let Some(f) = self.objects.borrow().get(path) { return Ok(f.clone()) }
        let mut out = vec![];
        for c in &self.ctxs {
            for r in c.searcher.segment_readers() {
                let count = c.mapping.count_slot(path).map(|s| r.fast_fields().column_opt::<i64>(s)).transpose()?.flatten();
                let mut n = 0u32;
                out.push(Rc::new(std::iter::once(0).chain((0..r.max_doc()).map(|d| { n += count.as_ref().and_then(|c| c.first(d)).unwrap_or(0) as u32; n })).collect()));
            }
        }
        self.objects.borrow_mut().insert(path.into(), out.clone());
        Ok(out)
    }
    /// The number of the object that each object is in, one of a nested field around its own.
    fn around(&self, path: &str, out: &str) -> Res<Vec<Rc<Vec<u32>>>> {
        let key = (path.to_string(), out.to_string());
        if let Some(a) = self.around.borrow().get(&key) { return Ok(a.clone()) }
        let (own, outer) = (self.first_objects(path)?, self.first_objects(out)?);
        let mut firsts = own.iter().zip(&outer);
        let mut all = vec![];
        for c in &self.ctxs {
            let way = c.mapping.way_up(path, out);
            for r in c.searcher.segment_readers() {
                let (own, outer) = firsts.next().expect("one for each segment");
                let up = crate::nested::Up::open(&way, r)?;
                all.push(Rc::new((0..r.max_doc()).flat_map(|d| (0..own[d as usize + 1] - own[d as usize]).map(move |n| (d, n))).map(|(d, n)| outer[d as usize] + up.as_ref().and_then(|u| u.of(d, i64::from(n))).unwrap_or(0) as u32).collect::<Vec<_>>()));
            }
        }
        self.around.borrow_mut().insert(key, all.clone());
        Ok(all)
    }
}

/// The spec in a request, checked for what can be seen without looking at any index.
pub fn check(spec: &Value) -> Res<()> { pipeline::check(spec) }

pub fn run(over: &Over, spec: &Value, docs: &Matches) -> Res<Value> {
    over.buckets.set(0);
    let seen = vec![true; over.ctxs.len()];
    let mut out = all(&Place { over, seen: &seen, level: &Level::Records, whole: false, within: &[], moment: Moment::Real }, spec, docs)?;
    if over.typed { name_types(&mut out) }
    Ok(out)
}

/// Where aggregations are: in which buckets, and what those have.
#[derive(Clone, Copy)]
struct Place<'a> {
    over: &'a Over<'a>,
    /// The indexes that have a say in how things are written, which are those that made the bucket this is in.
    seen: &'a [bool],
    level: &'a Level,
    /// Inside [global], where it's not about what the query found.
    whole: bool,
    /// The aggregations around it, from the outside in.
    within: &'a [Around<'a>],
    moment: Moment,
}
/// Why an aggregation is worked out: for a bucket that's in an answer, for one that only fills a gap between others, or
/// to see whether there's a mistake in it when there's no bucket.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Moment { Real, Gap, Check }
/// An aggregation around another one, and the start of the bucket that one is in.
#[derive(Clone, Copy)]
struct Around<'a> { name: &'a str, kind: &'a str, periods: Option<(&'a crate::zones::Periods, i64)> }

/// The parts of one aggregation: its type, what it's asked, and the aggregations inside it.
struct Def<'a> { kind: &'a str, body: &'a Value, subs: Option<&'a Value>, meta: Option<&'a Value> }
fn definition<'a>(name: &str, def: &'a Value) -> Res<Def<'a>> {
    let def = def.as_object().ok_or_else(|| EsError::parse(format!("aggregation [{name}] must be an object")))?;
    let mut kinds = def.iter().filter(|(k, _)| !["aggs", "aggregations", "meta"].contains(&k.as_str()));
    let (Some((kind, body)), None) = (kinds.next(), kinds.next()) else { return Err(EsError::parse(format!("aggregation [{name}] needs exactly one type"))) };
    if let Some((k, _)) = body.as_object().into_iter().flatten().find(|(_, v)| v.is_null()) { return Err(EsError::new(400, "x_content_parse_exception", format!("[{kind}] {k} doesn't support values of type: VALUE_NULL"))) }
    let meta = def.get("meta");
    if meta.is_some_and(|m| !m.is_object()) { return Err(EsError::parse(format!("Expected [START_OBJECT] under [meta], but got a [{}] in [{name}]", crate::error::token(def.get("meta").unwrap_or(&Value::Null))))) }
    Ok(Def { kind, body, subs: def.get("aggs").or(def.get("aggregations")), meta })
}
fn object<'a>(spec: &'a Value) -> Res<&'a Map<String, Value>> { spec.as_object().ok_or_else(|| EsError::parse("[aggs] must be an object")) }

fn all(at: &Place, spec: &Value, docs: &Matches) -> Res<Value> {
    let mut out = Map::new();
    for (name, def) in object(spec)? {
        let d = definition(name, def)?;
        if pipeline::is(d.kind) { continue }
        let mut one = one(at, name, &d, docs)?;
        if let Some(m) = d.meta { one["meta"] = m.clone() }
        out.insert(name.clone(), one);
    }
    if at.moment != Moment::Check { pipeline::beside(spec, &mut out, at.over.typed)? }
    Ok(Value::Object(out))
}
fn one(at: &Place, name: &str, d: &Def, docs: &Matches) -> Res<Value> {
    let a = Agg { over: at.over, name, kind: d.kind, body: d.body, subs: d.subs, docs, seen: at.seen, level: at.level, whole: at.whole, within: at.within, used: Cell::new(false), says: Cell::new(""), moment: at.moment, gap: Cell::new(false) };
    let mut one = result(&a)?;
    // Without a bucket, nothing has looked at the ones inside yet. A mistake in them is an error all the same.
    if let Some(s) = d.subs && !a.used.get() { all(&Place { within: &a.around(None), moment: Moment::Check, ..*at }, s, &nothing_like(docs))?; }
    if at.over.typed { one[KIND] = json!(typed_name(&a)) }
    Ok(one)
}

fn result(a: &Agg) -> Res<Value> {
    let &Agg { name, kind, .. } = a;
    if a.subs.is_some() && METRICS.contains(&kind) {
        return Err(if kind == "top_hits" { EsError::bad(format!("Aggregator [{name}] of type [{kind}] cannot accept sub-aggregations")) } else { EsError::new(500, "aggregation_initialization_exception", format!("Aggregator [{name}] of type [{kind}] cannot accept sub-aggregations")) })
    }
    match kind {
        "terms" => a.terms(),
        "rare_terms" => a.rare_terms(),
        "significant_terms" => a.significant_terms(),
        "significant_text" => a.significant_text(),
        "multi_terms" => a.multi_terms(),
        "composite" => a.composite(),
        "avg" | "min" | "max" | "sum" | "stats" | "value_count" | "extended_stats" => a.metric(),
        "percentiles" => a.percentiles(),
        "percentile_ranks" => a.percentile_ranks(),
        "median_absolute_deviation" => a.median_absolute_deviation(),
        "boxplot" => a.boxplot(),
        "weighted_avg" => a.weighted_avg(),
        "string_stats" => a.string_stats(),
        "matrix_stats" => a.matrix_stats(),
        "rate" => a.rate(),
        "scripted_metric" => a.scripted_metric(),
        "cardinality" => a.cardinality(),
        "top_hits" => a.top_hits(),
        "top_metrics" => a.top_metrics(),
        "range" | "date_range" => a.range(),
        "ip_range" => a.ip_range(),
        "ip_prefix" => a.ip_prefix(),
        "geo_distance" => a.geo_distance(),
        "geo_bounds" => a.geo_bounds(),
        "geo_centroid" => a.geo_centroid(),
        "geohash_grid" | "geotile_grid" => a.grid(),
        "histogram" => a.histogram(),
        "date_histogram" => a.date_histogram(),
        "auto_date_histogram" => a.auto_date_histogram(),
        "filter" => a.filter(),
        "filters" => a.filters(),
        "adjacency_matrix" => a.adjacency_matrix(),
        "missing" => a.missing(),
        "global" => a.global(),
        "nested" => a.nested(),
        "reverse_nested" => a.reverse_nested(),
        "sampler" | "diversified_sampler" => a.sampler(),
        "random_sampler" => a.random_sampler(),
        _ => Err(EsError::parse(format!("Speir doesn't support the [{kind}] aggregation, used by [{name}]"))),
    }
}

fn keep(docs: &Matches, mut test: impl FnMut(usize, u32) -> bool) -> Matches {
    docs.iter().enumerate().map(|(s, all)| { let mut kept = all.empty_like(); for d in all { if test(s, d) { kept.push(d) } } kept }).collect()
}
fn nothing_like(docs: &[Docs]) -> Matches { docs.iter().map(Docs::empty_like).collect() }
fn len(docs: &[Docs]) -> u64 { docs.iter().map(|d| d.len() as u64).sum() }

/// Processor cores that aren't busy with a search's extra threads.
static SPARE_CORES: LazyLock<AtomicUsize> = LazyLock::new(|| AtomicUsize::new(std::thread::available_parallelism().map_or(1, |n| n.get()) - 1));
/// Do each piece of work, on several cores when that's worth it and some are free.
fn parallel<T: Send, R: Send>(work: Vec<T>, worth_it: bool, f: impl Fn(T) -> R + Sync) -> Vec<R> {
    let mut helpers = 0;
    if worth_it { let _ = SPARE_CORES.fetch_update(Relaxed, Relaxed, |spare| { helpers = spare.min(work.len().saturating_sub(1)); Some(spare - helpers) }); }
    struct GiveBack(usize);
    impl Drop for GiveBack { fn drop(&mut self) { SPARE_CORES.fetch_add(self.0, Relaxed); } }
    let _cores = GiveBack(helpers);
    if helpers == 0 { return work.into_iter().map(f).collect() }
    let mut out: Vec<Option<R>> = work.iter().map(|_| None).collect();
    let queue = Mutex::new(work.into_iter().zip(&mut out));
    let run = || loop { let next = queue.lock().unwrap().next(); let Some((item, slot)) = next else { return }; *slot = Some(f(item)) };
    let until = Until::now();
    std::thread::scope(|s| { for _ in 0..helpers { let _ = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, || { let _until = Until::new(until); run() }); } run() });
    drop(queue);
    out.into_iter().map(|r| r.expect("every piece is done")).collect()
}

struct Agg<'a> { over: &'a Over<'a>, name: &'a str, kind: &'a str, body: &'a Value, subs: Option<&'a Value>, docs: &'a Matches, seen: &'a [bool], level: &'a Level, whole: bool, within: &'a [Around<'a>], used: Cell<bool>,
    /// What kind its answer is, if that depends on the field.
    says: Cell<&'static str>,
    moment: Moment, /** Whether the next bucket is one that only fills a gap. */ gap: Cell<bool>,
}

impl<'a> Agg<'a> {
    fn check(&self, allowed: &[&str]) -> Res<()> { self.check_in(self.body, allowed) }
    fn check_in(&self, body: &Value, allowed: &[&str]) -> Res<()> {
        let o = body.as_object().ok_or_else(|| EsError::parse(format!("[{}] must be an object", self.kind)))?;
        match o.keys().find(|k| !allowed.contains(&k.as_str())) { Some(k) => Err(EsError::parse(format!("Speir doesn't support [{k}] in the [{}] aggregation [{}]", self.kind, self.name))), None => Ok(()) }
    }
    fn number(&self, k: &str) -> Res<Option<f64>> { self.body.get(k).filter(|v| !v.is_null()).map(|v| values::number(v).ok_or_else(|| EsError::new(400, "x_content_parse_exception", format!("[{}] failed to parse field [{k}]: it must be a number", self.kind)))).transpose() }
    /// A whole number that's no less than `least`.
    fn whole_number(&self, k: &str, least: i64) -> Res<Option<usize>> {
        let Some(n) = self.number(k)? else { return Ok(None) };
        if n < least as f64 { return Err(EsError::bad(format!("[{k}] must be greater than {}. Found [{n}] in [{}]", if least == 1 { "0".into() } else { format!("or equal to {least}") }, self.name))) }
        Ok(Some(n as usize))
    }
    fn yes(&self, k: &str) -> Res<bool> { match self.body.get(k) { None | Some(Value::Null) => Ok(false), Some(v) => v.as_bool().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[{k}] in [{}] must be true or false", self.name))) } }

    /// What's around the aggregations inside this one.
    fn around<'b>(&'b self, periods: Option<(&'b crate::zones::Periods, i64)>) -> Vec<Around<'b>> { self.within.iter().copied().chain([Around { name: self.name, kind: self.kind, periods }]).collect() }
    fn bucket(&self, head: Value, docs: &Matches, seen: &[bool]) -> Res<Value> { self.bucket_at(head, docs, seen, self.level, self.whole, None) }
    fn bucket_at(&self, mut head: Value, docs: &Matches, seen: &[bool], level: &Level, whole: bool, periods: Option<(&crate::zones::Periods, i64)>) -> Res<Value> {
        self.over.count_buckets(1)?;
        head["doc_count"] = json!(len(docs));
        self.used.set(true);
        if let Some(s) = self.subs {
            if let Value::Object(o) = all(&Place { over: self.over, seen, level, whole, within: &self.around(periods), moment: if self.gap.get() && self.moment == Moment::Real { Moment::Gap } else { self.moment } }, s, docs)? { head.as_object_mut().unwrap().extend(o) }
        }
        Ok(head)
    }
    /// The same for a bucket that only exists because of its records.
    fn bucket_of(&self, head: Value, docs: &Matches) -> Res<Value> {
        let having = self.over.having(docs);
        self.bucket(head, docs, if having.contains(&true) { &having } else { self.seen })
    }
    /// The answer of an aggregation with several buckets, once those that look at all of them together are done.
    fn list(&self, mut head: Value, buckets: Vec<(String, Value)>, keyed: bool) -> Res<Value> {
        let buckets = match self.subs { Some(s) if self.moment != Moment::Check => pipeline::among(self.kind, s, buckets, self.over.typed)?, _ => buckets };
        head["buckets"] = if keyed { Value::Object(buckets.into_iter().collect()) } else { Value::Array(buckets.into_iter().map(|b| b.1).collect()) };
        Ok(head)
    }
}

/// What Elasticsearch calls the answer of an aggregation, which isn't always the name in the request.
fn typed_name(a: &Agg) -> String {
    match a.kind {
        _ if !a.says.get().is_empty() => a.says.get(),
        "diversified_sampler" => "sampler",
        "percentiles" => "tdigest_percentiles",
        "percentile_ranks" => "tdigest_percentile_ranks",
        kind => kind,
    }.into()
}
/// Where the kind of an aggregation is written while its names don't say it yet.
const KIND: &str = "\0kind";
fn name_types(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(name_types),
        Value::Object(o) => {
            if o.values().any(|v| v.get(KIND).is_some()) {
                *o = std::mem::take(o).into_iter().map(|(k, mut v)| match v.as_object_mut().and_then(|v| v.shift_remove(KIND)) { Some(kind) => (format!("{}#{k}", kind.as_str().unwrap_or_default()), v), None => (k, v) }).collect();
            }
            for (k, v) in o { if !k.starts_with("top_hits#") { name_types(v) } }
        }
        _ => {}
    }
}
