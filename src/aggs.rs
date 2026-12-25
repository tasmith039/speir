//! Aggregations. Each works on the list of matching records, so nested ones are the same code on a smaller list,
//! and every count is exact, over several indexes too.
use crate::columns::Words;
use crate::dates::{self, Format, Unit};
use crate::docs::{Among, BATCH, Docs};
use crate::error::{EsError, Res};
use crate::mapping::{self, FieldDef, Kind, Type, Typed, signed};
use crate::query::{Ctx, narrow};
use crate::search::Matches;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use tantivy::Searcher;
use tantivy::columnar::Column;
use tantivy::query::{EnableScoring, Query};

/// In a whole answer, with those inside others. Without a limit one request could use up all the memory.
const MAX_BUCKETS: usize = 65_536;
const METRICS: [&str; 7] = ["avg", "min", "max", "sum", "stats", "value_count", "cardinality"];

/// The indexes whose records are counted, and which of all the segments are each one's.
pub struct Over<'a> { ctxs: Vec<&'a Ctx<'a>>, spans: Vec<Range<usize>> }
impl<'a> Over<'a> {
    pub fn new(ctxs: Vec<&'a Ctx<'a>>) -> Self {
        let mut end = 0;
        let spans = ctxs.iter().map(|c| { let from = end; end += c.searcher.segment_readers().len(); from..end }).collect();
        Over { ctxs, spans }
    }
    fn several(&self) -> bool { self.ctxs.len() > 1 }
    /// Something for each index. An error says which one it's from.
    fn each<T>(&self, mut f: impl FnMut(&'a Ctx<'a>) -> Res<T>) -> Res<Vec<T>> { self.ctxs.iter().map(|c| f(c).map_err(|e| if self.ctxs.len() > 1 { e.of(&c.index.name) } else { e })).collect() }
    /// The indexes that have any of these records.
    fn having(&self, docs: &Matches) -> Vec<bool> { self.spans.iter().map(|s| docs[s.clone()].iter().any(|d| d.len() > 0)).collect() }
    fn count_buckets(&self, more: usize) -> Res<()> {
        let all = &self.ctxs[0].buckets;
        all.set(all.get() + more);
        if all.get() > MAX_BUCKETS { return Err(EsError::new(400, "too_many_buckets_exception", format!("Trying to create too many buckets. Must be less than or equal to: [{MAX_BUCKETS}]."))) }
        Ok(())
    }
}

pub fn run(over: &Over, spec: &Value, docs: &Matches) -> Res<Value> {
    over.ctxs[0].buckets.set(0);
    all(over, spec, docs, &vec![true; over.ctxs.len()])
}
/// `seen` are the indexes that have a say in how things are written, which are those that made the bucket this is in.
fn all(over: &Over, spec: &Value, docs: &Matches, seen: &[bool]) -> Res<Value> {
    let spec = spec.as_object().ok_or_else(|| EsError::parse("[aggs] must be an object"))?;
    let mut out = Map::new();
    for (name, def) in spec {
        let def = def.as_object().ok_or_else(|| EsError::parse(format!("aggregation [{name}] must be an object")))?;
        let subs = def.get("aggs").or(def.get("aggregations"));
        let mut kinds = def.iter().filter(|(k, _)| !["aggs", "aggregations", "meta"].contains(&k.as_str()));
        let (Some((kind, body)), None) = (kinds.next(), kinds.next()) else { return Err(EsError::parse(format!("aggregation [{name}] needs exactly one type"))) };
        let a = Agg { over, name, kind, body, subs, docs, seen, used: Cell::new(false) };
        let mut one = result(&a)?;
        if let Some(m) = def.get("meta") { if !m.is_object() { return Err(EsError::parse(format!("[meta] of aggregation [{name}] must be an object"))) } one["meta"] = m.clone() }
        out.insert(name.clone(), one);
        // Without a bucket, nothing has looked at the ones inside yet. A mistake in them is an error all the same.
        if let Some(s) = subs && !a.used.get() { all(over, s, &nothing_like(docs), seen)?; }
    }
    Ok(Value::Object(out))
}

fn result(a: &Agg) -> Res<Value> {
    let &Agg { name, kind, body, docs, .. } = a;
    if a.subs.is_some() && METRICS.contains(&kind) { return Err(EsError::new(500, "aggregation_initialization_exception", format!("Aggregator [{name}] of type [{kind}] cannot accept sub-aggregations"))) }
    match kind {
        "terms" => a.terms(),
        "avg" | "min" | "max" | "sum" | "stats" | "value_count" => a.metric(),
        "cardinality" => a.cardinality(),
        "range" => a.range(),
        "histogram" => a.histogram(),
        "date_histogram" => a.date_histogram(),
        "filter" => { Ok(a.matching_buckets(&[body])?.remove(0)) }
        "filters" => a.filters(),
        "missing" => { a.check(&["field"])?; let has = a.columns(&a.fields()?)?; a.bucket(json!({}), &keep(docs, |s, d| !has[s].has(d)), a.seen) }
        _ => Err(EsError::parse(format!("Speir doesn't support the [{kind}] aggregation, used by [{name}]"))),
    }
}

fn keep(docs: &Matches, mut test: impl FnMut(usize, u32) -> bool) -> Matches {
    docs.iter().enumerate().map(|(s, all)| { let mut kept = all.empty_like(); for d in all { if test(s, d) { kept.push(d) } } kept }).collect()
}
/// How many of these records match a query, and which ones if they're needed.
fn matches_among(searcher: &Searcher, q: Box<dyn Query>, docs: &[Docs], among: &Arc<dyn Query>, keep: bool) -> Res<(u64, Matches)> {
    let (off, segments) = (EnableScoring::disabled_from_searcher(searcher), searcher.segment_readers());
    // Counting from every record needs no list, and for one word it's just a number to look up.
    if !keep && segments.iter().zip(docs).all(|(r, d)| d.len() == r.max_doc()) {
        let weight = q.weight(off)?;
        return Ok((segments.iter().map(|r| weight.count(r).map(u64::from)).sum::<tantivy::Result<u64>>()?, vec![]));
    }
    let weight = narrow(q, among.clone()).unwrap_or_else(|q| q).weight(off)?;
    let (mut n, mut found) = (0, nothing_like(docs));
    for ((reader, docs), found) in segments.iter().zip(docs).zip(&mut found) {
        if docs.len() == 0 { continue }
        docs.each_match(&mut *weight.scorer(reader, 1.0)?, |d| { n += 1; if keep { found.push(d) } });
    }
    Ok((n, found))
}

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
    std::thread::scope(|s| { for _ in 0..helpers { s.spawn(run); } run() });
    drop(queue);
    out.into_iter().map(|r| r.expect("every piece is done")).collect()
}

/// A number as Java writes it: 0.5, 1.0, 1.0E7.
pub fn java_number(v: f64) -> String {
    if v == 0.0 || (1e-3..1e7).contains(&v.abs()) { return format!("{v:?}") }
    let s = format!("{v:E}");
    match s.split_once('E') { Some((n, e)) if !n.contains('.') => format!("{n}.0E{e}"), _ => s }
}
fn nothing_like(docs: &[Docs]) -> Matches { docs.iter().map(Docs::empty_like).collect() }
fn len(docs: &Matches) -> u64 { docs.iter().map(|d| d.len() as u64).sum() }

enum Col { Text(Words), Int(Column<i64>, Scale), Float(Column<f64>), Empty,
    /// Every record has this word: the name of its index.
    Same(String),
}
/// Nanoseconds are counted by the millisecond, as Elasticsearch does.
#[derive(Clone, Copy)]
struct Scale { nanos: bool, unsigned: bool }
impl Scale {
    #[inline] fn of(self, v: i64) -> i64 { if self.nanos { v.div_euclid(1_000_000) } else { v } }
    #[inline] fn float(self, v: i64) -> f64 { if self.unsigned { signed(v) as f64 } else { self.of(v) as f64 } }
}
impl Col {
    fn has(&self, d: u32) -> bool { match self { Col::Text(c) => c.has(d), Col::Int(c, _) => c.first(d).is_some(), Col::Float(c) => c.first(d).is_some(), Col::Same(_) => true, Col::Empty => false } }
    fn each_f64(&self, d: u32, mut f: impl FnMut(f64)) { match self { Col::Int(c, scale) => c.values_for_doc(d).for_each(|v| f(scale.of(v) as f64)), Col::Float(c) => c.values_for_doc(d).for_each(f), _ => {} } }
}
/// Every word of these records, by number.
fn each_word(c: &Words, docs: &Docs, mut f: impl FnMut(u32, u64)) {
    if c.many() { for d in docs { for o in c.of(d) { f(d, o) } } } else { each_value(c.ords(), docs, f) }
}
/// How a field's values are written, when that's not as a number.
#[derive(Clone)]
enum Shown { Date(Vec<Format>), Bool }
impl Shown { fn text(&self, v: f64) -> String { match self { Shown::Date(f) => dates::show(v as i64, 0, f), Shown::Bool => (v != 0.0).to_string() } } }

/// Every value of these records, a batch at a time when each has one at most.
fn each_value<T: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static>(c: &Column<T>, docs: &Docs, mut f: impl FnMut(u32, T)) {
    if c.get_cardinality().is_multivalue() { for d in docs { for v in c.values_for_doc(d) { f(d, v) } } return }
    let mut found = [None; BATCH];
    docs.batches(|batch| {
        let found = &mut found[..batch.len()];
        found.fill(None);
        c.first_vals(batch, found);
        for (d, v) in batch.iter().zip(found) { if let Some(v) = v { f(*d, *v) } }
    });
}

/// Numbers values from 0, in the order they first come up. Quick when the same few keep coming back, as months do.
struct Numbered { values: Vec<u64>, all: HashMap<u64, u32>, recent: [(u64, u32); 256] }
impl Numbered {
    fn new() -> Self { Numbered { values: vec![], all: HashMap::new(), recent: [(0, u32::MAX); 256] } }
    fn of(&mut self, value: u64) -> usize {
        let recent = &mut self.recent[(value.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize];
        if recent.0 != value || recent.1 == u32::MAX {
            let n = *self.all.entry(value).or_insert_with(|| { self.values.push(value); self.values.len() as u32 - 1 });
            *recent = (value, n);
        }
        recent.1 as usize
    }
}
/// Add these records to the counts of their values, once for each different value a record has.
fn tally<T: PartialOrd + Copy + Default + std::fmt::Debug + Send + Sync + 'static>(c: &Column<T>, docs: &Docs, numbered: &mut Numbered, counts: &mut Vec<u64>, raw: impl Fn(T) -> u64) {
    let mut add = |v| { let n = numbered.of(v); if n == counts.len() { counts.push(0) } counts[n] += 1 };
    if !c.get_cardinality().is_multivalue() { return each_value(c, docs, |_, v| add(raw(v))) }
    let mut seen = vec![];
    for d in docs { seen.clear(); for v in c.values_for_doc(d).map(&raw) { if !seen.contains(&v) { seen.push(v); add(v) } } }
}

/// What the field of an aggregation is in each index. `None` where it isn't mapped, which gives an empty result as in Elasticsearch.
type Fields = Vec<Option<Arc<FieldDef>>>;
/// Which index's date format counts, when they differ.
#[derive(Clone, Copy, PartialEq)]
enum Lead { First, FirstMapped }
/// How the values of a field are compared, if it's not the same type everywhere.
#[derive(Clone, Copy, PartialEq)]
enum Family { Text, Int, Unsigned, Float }

struct Agg<'a> { over: &'a Over<'a>, name: &'a str, kind: &'a str, body: &'a Value, subs: Option<&'a Value>, docs: &'a Matches, seen: &'a [bool], used: Cell<bool> }

impl<'a> Agg<'a> {
    fn check(&self, allowed: &[&str]) -> Res<()> {
        let o = self.body.as_object().ok_or_else(|| EsError::parse(format!("[{}] must be an object", self.kind)))?;
        match o.keys().find(|k| !allowed.contains(&k.as_str())) { Some(k) => Err(EsError::parse(format!("Speir doesn't support [{k}] in the [{}] aggregation [{}]", self.kind, self.name))), None => Ok(()) }
    }
    fn of_index(&self) -> bool { self.body["field"] == mapping::INDEX && ["terms", "value_count", "cardinality", "missing"].contains(&self.kind) }
    fn fields(&self) -> Res<Fields> {
        let n = self.body["field"].as_str().ok_or_else(|| EsError::parse(format!("[{}] needs a [field]", self.kind)))?;
        if self.of_index() { return Ok(vec![None; self.over.ctxs.len()]) }
        if mapping::METADATA.contains(&n) && ![mapping::IGNORED, mapping::ROUTING].contains(&n) { return Err(EsError::unsupported(format!("aggregating on [{n}]"))) }
        self.over.each(|c| { let f = c.mapping.field(n); if let Some(f) = &f { f.column()?; } Ok(f) })
    }
    fn number_fields(&self) -> Res<Fields> {
        let fields = self.fields()?;
        let mut of = fields.iter();
        self.over.each(|_| match of.next().and_then(Option::as_ref) {
            Some(f) if f.kind() == Kind::Keyword || f.ty == Type::Bool && self.kind == "date_histogram" => Err(EsError::bad(format!("Field [{}] of type [{}] is not supported for aggregation [{}]", f.path, f.type_name(), self.kind)).alone()),
            Some(f) if f.ty == Type::Unsigned => Err(EsError::unsupported(format!("the [{}] aggregation on [{}], an unsigned_long", self.kind, f.path))),
            _ => Ok(()),
        })?;
        Ok(fields)
    }
    fn family(&self, fields: &Fields) -> Res<Family> {
        if self.of_index() { return Ok(Family::Text) }
        let mut all = fields.iter().flatten().map(|f| match f.kind() { Kind::Keyword => Family::Text, Kind::Float => Family::Float, _ if f.ty == Type::Unsigned => Family::Unsigned, _ => Family::Int });
        let first = all.next().unwrap_or(Family::Int);
        // Elasticsearch writes the large numbers as dates or booleans, and then can't send them.
        if fields.iter().flatten().any(|f| f.ty == Type::Unsigned) && fields.iter().flatten().any(|f| f.ty == Type::Bool || f.date().is_some()) { return Err(EsError::unsupported(format!("[{}] on a field that's an unsigned_long in one index and a date or a boolean in another", self.kind))) }
        all.try_fold(first, |a, b| match (a, b) {
            _ if a == b => Ok(a),
            (Family::Text, _) | (_, Family::Text) => Err(EsError::bad(format!("Merging/Reducing the aggregations failed when computing the aggregation [{}] because the field you gave in the aggregation query existed as two different types in two different indices", self.name))),
            _ => Ok(Family::Float),
        })
    }
    /// How to write the field's values: with [format], if the request has one.
    fn shown(&self, fields: &Fields, lead: Lead) -> Res<Option<Shown>> {
        let first = fields.iter().zip(self.seen).filter(|(_, s)| **s).map(|(f, _)| f.as_deref()).next().flatten();
        let f = first.or(fields.iter().zip(self.seen).filter_map(|(f, s)| f.as_deref().filter(|_| *s)).next()).or(fields.iter().flatten().next().map(|f| &**f));
        if lead == Lead::First && f.is_some() && first.is_none() {
            // As Elasticsearch does, which takes the format for one of numbers then.
            if self.body.get("format").is_some_and(|f| !f.is_null()) { return Err(EsError::unsupported(format!("[format] in [{}], whose field isn't in every one of these indexes", self.name))) }
            return Ok(None)
        }
        let asked = match self.body.get("format") { None | Some(Value::Null) => None, Some(Value::String(s)) => Some(s), Some(f) => return Err(EsError::parse(format!("bad [format] {f} in [{}]", self.name))) };
        match (f.map(|f| (&f.ty, f.date())), asked) {
            (Some((_, Some((own, _)))), None) => Ok(Some(Shown::Date(own.to_vec()))),
            (Some((_, Some(_))) | None, Some(s)) => Ok(Some(Shown::Date(dates::parse_formats(Some(s))?))),
            (Some((Type::Bool, _)), None) => Ok(Some(Shown::Bool)),
            (Some(_), Some(s)) => Err(EsError::unsupported(format!("[format: {s}] in [{}], which isn't about a date field", self.name))),
            _ => Ok(None),
        }
    }
    /// The values of the field in every segment of every index.
    fn columns(&self, fields: &Fields) -> Res<Vec<Col>> {
        let mut out = vec![];
        for (ctx, f) in self.over.ctxs.iter().zip(fields) {
            for seg in ctx.searcher.segment_readers() {
                let Some(f) = f else { out.push(if self.of_index() { Col::Same(ctx.index.name.clone()) } else { Col::Empty }); continue };
                let (slot, ff) = (f.column()?, seg.fast_fields());
                let scale = Scale { nanos: matches!(f.ty, Type::DateNanos(_)), unsigned: f.ty == Type::Unsigned };
                out.push(match f.kind() { Kind::Keyword => Words::open(seg, f, slot)?.map_or(Col::Empty, Col::Text), Kind::Float => ff.column_opt::<f64>(slot)?.map_or(Col::Empty, Col::Float), _ => ff.column_opt::<i64>(slot)?.map_or(Col::Empty, |c| Col::Int(c, scale)) });
            }
        }
        Ok(out)
    }
    fn number(&self, k: &str) -> Res<Option<f64>> { self.body.get(k).map(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| EsError::parse(format!("[{k}] must be a number")))).transpose() }
    fn bucket(&self, mut head: Value, docs: &Matches, seen: &[bool]) -> Res<Value> {
        self.over.count_buckets(1)?;
        head["doc_count"] = json!(len(docs));
        self.used.set(true);
        if let Some(s) = self.subs && let Value::Object(o) = all(self.over, s, docs, seen)? { head.as_object_mut().unwrap().extend(o) }
        Ok(head)
    }

    /// The same for a bucket that only exists because of its records.
    fn bucket_of(&self, head: Value, docs: &Matches) -> Res<Value> {
        let having = self.over.having(docs);
        self.bucket(head, docs, if having.contains(&true) { &having } else { self.seen })
    }

    /// A bucket of the records that match each query too.
    fn matching_buckets(&self, queries: &[&Value]) -> Res<Vec<Value>> {
        let keep = self.subs.is_some();
        let mut spans = self.over.spans.iter();
        let work = self.over.each(|c| {
            let docs = &self.docs[spans.next().expect("one for each index").clone()];
            let among: Arc<dyn Query> = Arc::new(Among(Arc::new(c.searcher.segment_readers().iter().map(|r| r.segment_id()).zip(docs.iter().cloned()).collect())));
            queries.iter().map(|q| Ok((c.searcher, c.query(q)?, docs, among.clone()))).collect::<Res<Vec<_>>>()
        })?;
        let found = parallel(work.into_iter().flatten().collect(), len(self.docs) > 20_000, |(searcher, q, docs, among)| matches_among(searcher, q, docs, &among, keep));
        let mut buckets: Vec<(u64, Matches)> = vec![(0, vec![]); queries.len()];
        for (i, f) in found.into_iter().enumerate() { let (b, (n, docs)) = (&mut buckets[i % queries.len()], f?); b.0 += n; b.1.extend(docs) }
        buckets.into_iter().map(|(n, docs)| if keep { self.bucket(json!({}), &docs, self.seen) } else { Ok(json!({"doc_count": n})) }).collect()
    }

    fn terms(&self) -> Res<Value> {
        self.check(&["field", "size", "order", "min_doc_count", "shard_size", "show_term_doc_count_error", "format"])?;
        let size = self.body.get("size").map_or(Ok(10), |s| s.as_u64().filter(|s| *s > 0).ok_or_else(|| EsError::bad("[size] must be greater than 0")))? as usize;
        let min = self.body.get("min_doc_count").map_or(Ok(1), |s| s.as_u64().filter(|m| *m > 0).ok_or_else(|| EsError::unsupported("[min_doc_count: 0] in [terms]")))?;
        let order: Vec<(String, bool)> = match self.body.get("order") {
            None => vec![("_count".into(), true)],
            Some(v) => v.as_array().cloned().unwrap_or_else(|| vec![v.clone()]).iter().map(|o| match o.as_object().and_then(|o| o.iter().next()) { Some((k, d)) if d == "asc" || d == "desc" => Ok((k.clone(), d == "desc")), _ => Err(EsError::parse("malformed [order] in [terms]")) }).collect::<Res<_>>()?,
        };
        if order.iter().any(|(k, _)| k != "_count" && k != "_key") { return Err(EsError::unsupported("ordering [terms] by a sub-aggregation")) }
        let mut result = json!({"doc_count_error_upper_bound": 0, "sum_other_doc_count": 0, "buckets": []});
        let fields = self.fields()?;
        if fields.iter().all(Option::is_none) && !self.of_index() { return Ok(result) }
        let (family, cols, shown) = (self.family(&fields)?, self.columns(&fields)?, self.shown(&fields, Lead::FirstMapped)?);

        // Count by value: within a segment by number, then joined by the value itself.
        #[derive(PartialEq, Eq, Hash, Clone, PartialOrd, Ord)]
        enum K { Text(String), Int(i64), Float(u64) }
        let float = |v: f64| if v.is_sign_negative() { !v.to_bits() } else { v.to_bits() ^ (1 << 63) };
        let mut counts: HashMap<K, u64> = HashMap::new();
        let (mut numbered, mut by_number) = (Numbered::new(), vec![]);
        for (col, docs) in cols.iter().zip(self.docs) {
            match col {
                Col::Text(c) => {
                    // A record has each word once.
                    let mut by_ord = vec![0u32; c.len()];
                    each_word(c, docs, |_, o| by_ord[o as usize] += 1);
                    c.each(by_ord.iter().enumerate().filter(|(_, n)| **n > 0).map(|(o, _)| o as u64), |o, t| {
                        let n = by_ord[o as usize] as u64;
                        if let Some(sum) = counts.get_mut(&K::Text(t.into())) { *sum += n } else { counts.insert(K::Text(t.into()), n); }
                    })?;
                }
                Col::Int(c, scale) if family == Family::Float => tally(c, docs, &mut numbered, &mut by_number, |v| float(scale.float(v))),
                Col::Int(c, scale) => tally(c, docs, &mut numbered, &mut by_number, |v| scale.of(v) as u64),
                Col::Float(c) => tally(c, docs, &mut numbered, &mut by_number, float),
                Col::Same(name) => if docs.len() > 0 { *counts.entry(K::Text(name.clone())).or_default() += docs.len() as u64 },
                Col::Empty => {}
            }
        }
        for (v, n) in numbered.values.iter().zip(by_number) { counts.insert(if family == Family::Float { K::Float(*v) } else { K::Int(*v as i64) }, n); }
        let mut top: Vec<(K, u64)> = counts.into_iter().collect();
        top.sort_by(|a, b| {
            for (k, desc) in &order { let o = if k == "_count" { a.1.cmp(&b.1) } else { a.0.cmp(&b.0) }; let o = if *desc { o.reverse() } else { o }; if o.is_ne() { return o } }
            a.0.cmp(&b.0)
        });
        // Elasticsearch's shards each send their best [shard_size] values, and it drops what's below [min_doc_count] after
        // that. With one index the answer is the same as there; over several, it stays exact.
        let sent = self.body.get("shard_size").and_then(Value::as_u64).map_or(if order[0].0 == "_key" { size } else { size + size / 2 + 10 }, |s| s as usize).max(size);
        let sent = if self.over.several() { top.len() } else { sent };
        let mut others: u64 = top.iter().skip(sent).map(|t| t.1).sum();
        if others > 0 && order[0] == ("_count".into(), false) { result["doc_count_error_upper_bound"] = json!(-1) }
        top.truncate(sent);
        top.retain(|(_, n)| *n >= min);
        others += top.iter().skip(size).map(|t| t.1).sum::<u64>();
        top.truncate(size);
        // With something inside, bucket() counts each one, but this many wouldn't get that far.
        if self.subs.is_none() || top.len() > MAX_BUCKETS { self.over.count_buckets(top.len())? }
        result["sum_other_doc_count"] = json!(others);

        // Records per chosen bucket, only when something nested needs them.
        let mut groups: Vec<Matches> = vec![];
        if self.subs.is_some() {
            groups = vec![nothing_like(self.docs); top.len()];
            // Values and words are numbered from 0, so finding a bucket is looking in a list.
            let mut bucket_of = vec![u32::MAX; numbered.values.len()];
            for (b, (k, _)) in top.iter().enumerate() {
                let raw = match k { K::Int(v) => *v as u64, K::Float(v) => *v, K::Text(_) => continue };
                bucket_of[numbered.of(raw)] = b as u32;
            }
            let field_of: Vec<&Option<Arc<FieldDef>>> = fields.iter().zip(&self.over.spans).flat_map(|(f, s)| s.clone().map(move |_| f)).collect();
            for (s, (col, docs)) in cols.iter().zip(self.docs).enumerate() {
                let mut put = |bucket: u32, d: u32| if let Some(g) = groups.get_mut(bucket as usize) { g[s].push(d) };
                match col {
                    Col::Text(c) => {
                        let mut bucket_of = vec![u32::MAX; c.len()];
                        for (b, (k, _)) in top.iter().enumerate() { if let (K::Text(t), Some(f)) = (k, field_of[s]) && let Ok(o) = c.find(f, t)? { bucket_of[o as usize] = b as u32 } }
                        each_word(c, docs, |d, o| put(bucket_of[o as usize], d));
                    }
                    Col::Int(c, scale) if family == Family::Float => each_value(c, docs, |d, v| put(bucket_of[numbered.of(float(scale.float(v)))], d)),
                    Col::Int(c, scale) => each_value(c, docs, |d, v| put(bucket_of[numbered.of(scale.of(v) as u64)], d)),
                    Col::Float(c) => each_value(c, docs, |d, v| put(bucket_of[numbered.of(float(v))], d)),
                    Col::Same(name) => if let Some(b) = top.iter().position(|(k, _)| matches!(k, K::Text(t) if t == name)) { for d in docs { put(b as u32, d) } },
                    Col::Empty => {}
                }
            }
        }
        let mut buckets = vec![];
        for (i, (k, n)) in top.into_iter().enumerate() {
            let mut head = match k { K::Text(t) => json!({"key": t}), K::Float(v) => json!({"key": f64::from_bits(if v >> 63 == 1 { v ^ (1 << 63) } else { !v })}), K::Int(v) => json!({"key": if family == Family::Unsigned { json!(signed(v)) } else { json!(v) }}) };
            if let (Some(s), Some(v)) = (&shown, head["key"].as_f64()) { head["key_as_string"] = json!(s.text(v)) }
            buckets.push(if self.subs.is_some() { self.bucket_of(head, &groups[i])? } else { head["doc_count"] = json!(n); head });
        }
        result["buckets"] = json!(buckets);
        Ok(result)
    }

    fn metric(&self) -> Res<Value> {
        self.check(if self.kind == "value_count" { &["field"] } else { &["field", "format"] })?;
        let fields = if self.kind == "value_count" { self.fields()? } else { self.number_fields()? };
        let (mut n, mut sum, mut min, mut max) = (0u64, 0f64, f64::INFINITY, f64::NEG_INFINITY);
        for (col, docs) in self.columns(&fields)?.iter().zip(self.docs) {
            if let Col::Text(c) = col { each_word(c, docs, |_, _| n += 1); continue }
            let mut add = |v: f64| { n += 1; sum += v; min = min.min(v); max = max.max(v) };
            match col { Col::Int(c, scale) => each_value(c, docs, |_, v| add(scale.of(v) as f64)), Col::Float(c) => each_value(c, docs, |_, v| add(v)), Col::Same(_) => n += docs.len() as u64, _ => {} }
        }
        if self.kind == "value_count" { return Ok(json!({"value": n})) }
        let shown = self.shown(&fields, if ["min", "max"].contains(&self.kind) { Lead::FirstMapped } else { Lead::First })?;
        let or_null = |v: f64| if n == 0 { Value::Null } else { json!(v) };
        if self.kind == "stats" {
            let mut out = json!({"count": n, "min": or_null(min), "max": or_null(max), "avg": or_null(sum / n as f64), "sum": sum});
            if let Some(s) = shown.filter(|_| n > 0) { for (k, v) in [("min", min), ("max", max), ("avg", sum / n as f64), ("sum", sum)] { out[format!("{k}_as_string")] = if let Shown::Bool = s { json!(v != 0.0) } else { json!(s.text(v)) } } }
            return Ok(out);
        }
        let value = match self.kind { "avg" => or_null(sum / n as f64), "min" => or_null(min), "max" => or_null(max), _ => json!(sum) };
        let mut out = json!({"value": value});
        if let (Some(s), Some(v)) = (shown, out["value"].as_f64()) { out["value_as_string"] = json!(s.text(v)) }
        Ok(out)
    }

    fn cardinality(&self) -> Res<Value> {
        self.check(&["field", "precision_threshold"])?;
        if let Some(p) = self.number("precision_threshold")?.filter(|p| *p < 0.0) { return Err(EsError::bad(format!("[precisionThreshold] must be greater than or equal to 0. Found [{p}] in [{}]", self.name))) }
        let fields = self.fields()?;
        if let Some(f) = fields.iter().flatten().find(|f| f.key.is_some()) { return Err(EsError::unsupported(format!("[cardinality] of [{}], one key of a flattened field: Elasticsearch always answers 0", f.path))) }
        let (mut words, mut numbers) = (HashSet::new(), HashSet::new());
        for (col, docs) in self.columns(&fields)?.iter().zip(self.docs) {
            if let Col::Same(name) = col { if docs.len() > 0 { words.insert(name.clone()); } continue }
            if let Col::Text(c) = col {
                let mut used = vec![false; c.len()];
                each_word(c, docs, |_, o| used[o as usize] = true);
                c.each(used.iter().enumerate().filter(|u| *u.1).map(|u| u.0 as u64), |_, t| { words.insert(t.to_string()); })?;
            } else { for d in docs { match col { Col::Int(c, scale) => numbers.extend(c.values_for_doc(d).map(|v| scale.of(v) as u64)), Col::Float(c) => numbers.extend(c.values_for_doc(d).map(f64::to_bits)), _ => {} } } }
        }
        Ok(json!({"value": words.len() + numbers.len()}))
    }

    fn range(&self) -> Res<Value> {
        self.check(&["field", "ranges", "keyed", "format"])?;
        if self.body.get("keyed").is_some_and(|k| k != false) { return Err(EsError::unsupported("[keyed] in [range]")) }
        let fields = self.number_fields()?;
        let (cols, shown) = (self.columns(&fields)?, self.shown(&fields, Lead::First)?);
        let mut buckets = vec![];
        for r in self.body["ranges"].as_array().ok_or_else(|| EsError::parse("[range] needs [ranges]"))? {
            if let Some(k) = r.as_object().ok_or_else(|| EsError::parse("each range must be an object"))?.keys().find(|k| !["from", "to", "key"].contains(&k.as_str())) { return Err(EsError::parse(format!("unknown key [{k}] in a range"))) }
            let edge = |ctx: &Ctx, f: &Option<Arc<FieldDef>>, k: &str| -> Res<Option<f64>> {
                match (r.get(k), f) {
                    (None | Some(Value::Null), _) => Ok(None),
                    (Some(v @ Value::String(_)), Some(f)) if f.date().is_some() => Ok(ctx.mapping.convert(f, v).map_err(EsError::alone)?.map(|t| if let Typed::Int(n) = t { if let Type::DateNanos(_) = f.ty { n.div_euclid(1_000_000) as f64 } else { n as f64 } } else { 0.0 })),
                    (Some(Value::String(s)), None) if s.parse::<f64>().is_err() => Err(EsError::bad(format!("For input string: \"{s}\"")).alone()),
                    (Some(v), _) => v.as_f64().map(Some).ok_or_else(|| EsError::parse(format!("[{k}] must be a number"))),
                }
            };
            let mut of = fields.iter();
            let edges = self.over.each(|c| { let f = of.next().expect("one for each index"); Ok((edge(c, f, "from")?, edge(c, f, "to")?)) })?;
            let (from, to) = edges[0];
            if edges.iter().any(|e| *e != edges[0]) { return Err(EsError::unsupported(format!("[{}], whose ranges aren't the same in each of these indexes", self.name))) }
            let inside = |v: f64| from.is_none_or(|a| v >= a) && to.is_none_or(|b| v < b);
            let m = keep(self.docs, |s, d| { let mut hit = false; cols[s].each_f64(d, |v| hit |= inside(v)); hit });
            let show = |v: Option<f64>| v.map_or("*".into(), |v| shown.as_ref().map_or_else(|| java_number(v), |s| s.text(v)));
            let mut head = json!({"key": r["key"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}-{}", show(from), show(to)))});
            for (k, v) in [("from", from), ("to", to)] { if let Some(v) = v { head[k] = json!(v); if let Some(s) = &shown { head[format!("{k}_as_string")] = json!(s.text(v)) } } }
            buckets.push(((from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY)), self.bucket(head, &m, self.seen)?));
        }
        buckets.sort_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
        Ok(json!({"buckets": buckets.into_iter().map(|b| b.1).collect::<Vec<_>>()}))
    }

    /// Group by `key(value)`, then fill gaps with `next` when empty buckets are wanted.
    fn group(&self, fields: &Fields, key: impl Fn(f64) -> i64, next: impl Fn(i64) -> Option<i64>, head: impl Fn(i64) -> Value) -> Res<Value> {
        let min = self.body.get("min_doc_count").map_or(Ok(0), |m| m.as_u64().ok_or_else(|| EsError::parse("[min_doc_count] must be a whole number")))?;
        let (mut numbered, mut groups): (_, Vec<Matches>) = (Numbered::new(), vec![]);
        for (s, (col, docs)) in self.columns(fields)?.iter().zip(self.docs).enumerate() {
            let mut put = |d: u32, v: f64| { if groups.len() > MAX_BUCKETS { return } let n = numbered.of(key(v) as u64); if n == groups.len() { groups.push(nothing_like(self.docs)) } groups[n][s].push(d) };
            match col { Col::Int(c, scale) => each_value(c, docs, |d, v| put(d, scale.of(v) as f64)), Col::Float(c) => each_value(c, docs, put), _ => {} }
            if groups.len() > MAX_BUCKETS { self.over.count_buckets(groups.len())? }
        }
        let groups: BTreeMap<i64, Matches> = numbered.values.iter().map(|k| *k as i64).zip(groups).collect();
        let empty = nothing_like(self.docs);
        let mut buckets = vec![];
        let mut expected: Option<i64> = None;
        for (k, m) in &groups {
            while min == 0 && let Some(e) = expected.filter(|e| e < k) {
                buckets.push(self.bucket_of(head(e), &empty)?);
                expected = next(e);
            }
            if len(m) >= min { buckets.push(self.bucket_of(head(*k), m)?) }
            expected = next(*k);
        }
        Ok(json!({"buckets": buckets}))
    }

    fn histogram(&self) -> Res<Value> {
        self.check(&["field", "interval", "min_doc_count", "offset", "format"])?;
        let step = self.number("interval")?.filter(|i| *i > 0.0).ok_or_else(|| EsError::bad("[interval] must be >0 for histogram aggregation"))?;
        let offset = self.number("offset")?.unwrap_or(0.0);
        let fields = self.number_fields()?;
        let shown = self.shown(&fields, Lead::First)?;
        self.group(&fields, |v| ((v - offset) / step).floor() as i64, |k| k.checked_add(1), |k| { let key = k as f64 * step + offset; let mut h = json!({"key": key}); if let Some(s) = &shown { h["key_as_string"] = json!(s.text(key)) } h })
    }

    fn date_histogram(&self) -> Res<Value> {
        self.check(&["field", "calendar_interval", "fixed_interval", "min_doc_count", "format"])?;
        let fields = self.number_fields()?;
        let shown = self.shown(&fields, Lead::FirstMapped)?;
        // Only numbers have no way to be written.
        let mapped = fields.iter().any(Option::is_some);
        let head = |k: i64| match &shown { Some(s) => json!({"key_as_string": s.text(k as f64), "key": k}), None if mapped => json!({"key": k}), None => json!({"key_as_string": dates::format(k), "key": k}) };
        match (self.body["calendar_interval"].as_str(), self.body["fixed_interval"].as_str()) {
            (Some(c), None) => {
                let unit = match c { "year" | "1y" => Unit::Year, "quarter" | "1q" => Unit::Quarter, "month" | "1M" => Unit::Month, "week" | "1w" => Unit::Week, "day" | "1d" => Unit::Day, "hour" | "1h" => Unit::Hour, "minute" | "1m" => Unit::Minute, _ => return Err(EsError::bad(format!("The supplied interval [{c}] could not be parsed as a calendar interval."))) };
                self.group(&fields, |v| unit.floor(v as i64), |k| unit.add(k, 1), head)
            }
            (None, Some(x)) => {
                let split = x.find(|c: char| !c.is_ascii_digit()).unwrap_or(x.len());
                let bad = || EsError::bad(format!("failed to parse [fixed_interval] [{x}]"));
                let unit: i64 = match &x[split..] { "ms" => 1, "s" => 1000, "m" => 60_000, "h" => 3_600_000, "d" => 86_400_000, _ => return Err(bad()) };
                let step = x[..split].parse::<i64>().ok().and_then(|n| n.checked_mul(unit)).filter(|s| *s > 0).ok_or_else(bad)?;
                self.group(&fields, |v| (v as i64).div_euclid(step) * step, |k| k.checked_add(step), head)
            }
            _ => Err(EsError::bad("[date_histogram] needs one of [calendar_interval] or [fixed_interval]").alone()),
        }
    }

    fn filters(&self) -> Res<Value> {
        self.check(&["filters"])?;
        match &self.body["filters"] {
            Value::Object(o) => Ok(json!({"buckets": o.keys().cloned().zip(self.matching_buckets(&o.values().collect::<Vec<_>>())?).collect::<Map<_, _>>()})),
            Value::Array(a) => Ok(json!({"buckets": self.matching_buckets(&a.iter().collect::<Vec<_>>())?})),
            _ => Err(EsError::parse("[filters] needs [filters]")),
        }
    }
}
