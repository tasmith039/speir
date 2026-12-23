//! `_search`: run a query once, keeping the best hits by score or by fields, and the matches for aggregations.
use crate::aggs;
use crate::dates;
use crate::error::{EsError, Res};
use crate::index::Index;
use crate::mapping::{self, Kind, Mapping, Type, Typed, convert};
use crate::query::Ctx;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::columnar::{Column, StrColumn, TermOrdHit};
use tantivy::query::{BooleanQuery, Occur, Query};
use tantivy::{DocAddress, DocId, Score, Searcher, SegmentOrdinal, SegmentReader};

const MAX_WINDOW: usize = 10_000;

/// Matching records per segment, in order.
pub type Matches = Vec<Vec<DocId>>;

#[derive(Clone, Debug)]
struct SortField { by: By, desc: bool, missing_first: bool, out: Out }
#[derive(Clone, Debug)]
enum By { Score, Doc, Number(String), Text(String), Nothing }
#[derive(Clone, Copy, Debug, PartialEq)]
enum Out { Score, Int, Float, Text }

/// A sort value that can be compared between segments. `rank` puts records with no value first or last.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key { rank: u8, value: KeyValue }
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum KeyValue { None, Number(u64), Text(String) }

fn i64_key(v: i64) -> u64 { (v as u64) ^ (1 << 63) }
fn f64_key(v: f64) -> u64 { let b = v.to_bits(); if v.is_sign_negative() { !b } else { b ^ (1 << 63) } }
fn key_f64(k: u64) -> f64 { f64::from_bits(if k >> 63 == 1 { k ^ (1 << 63) } else { !k }) }

fn parse_sort(v: Option<&Value>, m: &Mapping) -> Res<Vec<SortField>> {
    let list: Vec<&Value> = match v { None | Some(Value::Null) => return Ok(vec![]), Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    let mut out = vec![];
    for item in list {
        let (name, opts) = match item {
            Value::String(s) => (s.as_str(), json!({})),
            Value::Object(o) if o.len() == 1 => { let (k, v) = o.iter().next().unwrap(); (k.as_str(), match v { Value::String(s) => json!({"order": s}), Value::Object(_) => v.clone(), _ => return Err(EsError::parse(format!("malformed [sort] on [{k}]"))) }) }
            _ => return Err(EsError::parse("malformed [sort]: use \"field\", {\"field\": \"asc\"} or {\"field\": {\"order\": …}}")),
        };
        for k in opts.as_object().unwrap().keys() { if !["order", "missing", "unmapped_type"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in [sort]"))) } }
        let desc = match opts["order"].as_str() { None => name == "_score", Some("asc") => false, Some("desc") => true, Some(o) => return Err(EsError::parse(format!("unknown sort order [{o}]"))) };
        let missing_first = match opts.get("missing") { None => false, Some(v) if v == "_last" => false, Some(v) if v == "_first" => true, Some(v) => return Err(EsError::unsupported(format!("[missing: {v}] in [sort]; only _first and _last"))) };
        let (by, kind) = match name {
            "_score" => (By::Score, Out::Score),
            "_doc" => (By::Doc, Out::Int),
            _ => match m.field(name) {
                Some(f) => { let slot = f.column()?.to_string(); match f.kind() { Kind::Keyword => (By::Text(slot), Out::Text), Kind::Float => (By::Number(slot), Out::Float), _ => (By::Number(slot), Out::Int) } }
                None if opts.get("unmapped_type").is_some() => (By::Nothing, Out::Int),
                None => return Err(EsError::new(400, "query_shard_exception", format!("No mapping found for [{name}] in order to sort on"))),
            },
        };
        out.push(SortField { by, desc, missing_first, out: kind });
    }
    // Sorting by score alone is the default order.
    if let [SortField { by: By::Score, desc: true, .. }] = out.as_slice() { out.clear() }
    Ok(out)
}

fn parse_after(v: &Value, sort: &[SortField], m: &Mapping, names: Option<&Value>) -> Res<Vec<Key>> {
    let vals = v.as_array().ok_or_else(|| EsError::parse("[search_after] must be an array"))?;
    if sort.is_empty() { return Err(EsError::bad("[search_after] needs a [sort] on at least one field")) }
    if vals.len() != sort.len() { return Err(EsError::bad(format!("search_after has {} value(s) but sort has {}.", vals.len(), sort.len()))) }
    let names: Vec<String> = names.and_then(Value::as_array).cloned().unwrap_or_else(|| names.cloned().into_iter().collect()).iter().map(|i| i.as_str().map(str::to_string).or_else(|| i.as_object()?.keys().next().cloned()).unwrap_or_default()).collect();
    vals.iter().zip(sort).enumerate().map(|(i, (v, s))| {
        if v.is_null() { return Ok(Key { rank: if s.missing_first { 0 } else { 2 }, value: KeyValue::None }) }
        let bad = || EsError::bad(format!("[search_after] can't use {v} for sort value {}", i + 1));
        let value = match s.by {
            By::Score => KeyValue::Number(u64::from((v.as_f64().ok_or_else(bad)? as f32).to_bits())),
            By::Doc | By::Nothing => KeyValue::Number(v.as_u64().ok_or_else(bad)?),
            _ => match convert(m.field(&names[i]).ok_or_else(bad)?, v).map_err(|_| bad())?.ok_or_else(bad)? { Typed::Str(t) => KeyValue::Text(t), Typed::Int(n) => KeyValue::Number(i64_key(n)), Typed::Float(n) => KeyValue::Number(f64_key(n)) },
        };
        Ok(Key { rank: 1, value })
    }).collect()
}

struct Collect { sort: Vec<SortField>, limit: usize, after: Option<Vec<Key>>, keep_all: bool, need_score: bool, min_score: Option<f32> }

enum Source { Score, Number(Column<u64>), Text(StrColumn), Nothing }
struct SegCollect {
    sources: Vec<(Source, SortField)>,
    after: Option<Vec<u128>>,
    limit: usize,
    heap: BinaryHeap<(Vec<u128>, DocId, u32)>,
    scratch: Vec<u128>,
    total: u64,
    matches: Option<Vec<DocId>>,
    min_score: Option<f32>,
    max_score: f32,
    segment: SegmentOrdinal,
    seq: Column<u64>,
}
struct Hit { keys: Vec<Key>, addr: DocAddress, score: f32, seq: u64 }
struct SegFruit { hits: Vec<Hit>, total: u64, matches: Option<Vec<DocId>>, max_score: f32, segment: SegmentOrdinal }

/// Order-preserving code inside one segment: the missing rank, then the value, inverted for descending.
fn code(rank: u8, value: u64, desc: bool) -> u128 { (rank as u128) << 64 | (if desc { !value } else { value }) as u128 }

impl SegCollect {
    #[inline]
    fn add(&mut self, doc: DocId, score: Score) {
        if self.min_score.is_some_and(|m| score < m) { return }
        self.total += 1;
        if let Some(m) = &mut self.matches { m.push(doc) }
        if self.limit == 0 { return }
        if score > self.max_score { self.max_score = score }
        self.scratch.clear();
        if self.sources.is_empty() { self.scratch.push(!(score.to_bits() as u128)); }
        for (src, s) in &self.sources {
            let v = match src {
                Source::Score => Some(score.to_bits() as u64),
                Source::Number(c) => pick(c, doc, s.desc),
                Source::Text(c) => pick(c.ords(), doc, s.desc).map(|o| o * 2 + 1),
                Source::Nothing => None,
            };
            self.scratch.push(match v { Some(v) => code(1, v, s.desc), None => code(if s.missing_first { 0 } else { 2 }, 0, false) });
        }
        if self.after.as_ref().is_some_and(|a| self.scratch <= *a) { return }
        let n = self.scratch.len();
        if self.heap.len() == self.limit && self.scratch[..] > self.heap.peek().unwrap().0[..n] { return }
        // Equal records keep the order they were written in, so paging stays put when files are merged.
        self.scratch.push(self.seq.first(doc).unwrap_or(0) as u128);
        if self.heap.len() == self.limit {
            if self.scratch >= self.heap.peek().unwrap().0 { return }
            self.heap.pop();
        }
        self.heap.push((self.scratch.clone(), doc, score.to_bits()));
    }
}
/// For a list of values, ascending sorts by the smallest and descending by the largest.
#[inline]
fn pick(c: &Column<u64>, doc: DocId, desc: bool) -> Option<u64> {
    if c.get_cardinality().is_multivalue() { let v = c.values_for_doc(doc); if desc { v.max() } else { v.min() } } else { c.first(doc) }
}

impl SegmentCollector for SegCollect {
    type Fruit = tantivy::Result<SegFruit>;
    fn collect(&mut self, doc: DocId, score: Score) { self.add(doc, score) }
    fn harvest(self) -> Self::Fruit {
        let (sources, segment) = (self.sources, self.segment);
        let mut hits = vec![];
        for (keys, doc, score) in self.heap.into_sorted_vec() {
            let mut out = vec![];
            for (k, (src, s)) in keys.iter().zip(&sources) {
                let rank = (k >> 64) as u8;
                let raw = if s.desc { !(*k as u64) } else { *k as u64 };
                let value = match src { _ if rank != 1 => KeyValue::None, Source::Text(c) => { let mut t = String::new(); c.ord_to_str(raw / 2, &mut t)?; KeyValue::Text(t) } _ => KeyValue::Number(raw) };
                out.push(Key { rank, value });
            }
            hits.push(Hit { keys: out, addr: DocAddress::new(segment, doc), score: f32::from_bits(score), seq: *keys.last().unwrap() as u64 });
        }
        Ok(SegFruit { hits, total: self.total, matches: self.matches, max_score: self.max_score, segment })
    }
}

impl Collector for Collect {
    type Fruit = Vec<SegFruit>;
    type Child = SegCollect;
    fn requires_scoring(&self) -> bool { self.need_score }
    fn for_segment(&self, ord: SegmentOrdinal, reader: &SegmentReader) -> tantivy::Result<SegCollect> {
        let ff = reader.fast_fields();
        let seq = ff.u64(mapping::SEQ)?;
        let mut sources = vec![];
        for s in &self.sort {
            sources.push((match &s.by {
                By::Score => Source::Score,
                By::Doc => Source::Number(seq.clone()),
                By::Nothing => Source::Nothing,
                By::Number(slot) => ff.u64_lenient(slot)?.map_or(Source::Nothing, |(c, _)| Source::Number(c)),
                By::Text(slot) => ff.str(slot)?.map_or(Source::Nothing, Source::Text),
            }, s.clone()));
        }
        // Where the previous page ended, in this segment's terms. A word this segment lacks falls between two ordinals.
        let after = self.after.as_ref().map(|keys| keys.iter().zip(&sources).map(|(k, (src, s))| Ok(match (&k.value, src) {
            (KeyValue::None, _) => code(k.rank, 0, false),
            (KeyValue::Number(n), _) => code(1, *n, s.desc),
            (KeyValue::Text(t), Source::Text(c)) => code(1, match c.dictionary().term_ord_or_next(t.as_bytes())? { TermOrdHit::Exact(o) => o * 2 + 1, TermOrdHit::Next(o) => o.min(c.num_terms_u64()) * 2 }, s.desc),
            (KeyValue::Text(_), _) => code(1, 0, false),
        })).collect::<tantivy::Result<Vec<_>>>()).transpose()?;
        Ok(SegCollect { sources, after, limit: self.limit, heap: BinaryHeap::new(), scratch: vec![], total: 0, matches: self.keep_all.then(Vec::new), min_score: self.min_score, max_score: 0.0, segment: ord, seq })
    }
    fn merge_fruits(&self, fruits: Vec<tantivy::Result<SegFruit>>) -> tantivy::Result<Self::Fruit> { fruits.into_iter().collect() }
}
trait NumTerms { fn num_terms_u64(&self) -> u64; }
impl NumTerms for StrColumn { fn num_terms_u64(&self) -> u64 { self.num_terms() as u64 } }

fn compare(a: &Hit, b: &Hit, sort: &[SortField]) -> Ordering {
    if sort.is_empty() { return b.score.total_cmp(&a.score).then(a.seq.cmp(&b.seq)) }
    for ((x, y), s) in a.keys.iter().zip(&b.keys).zip(sort) {
        let o = x.rank.cmp(&y.rank).then_with(|| if s.desc { y.value.cmp(&x.value) } else { x.value.cmp(&y.value) });
        if o != Ordering::Equal { return o }
    }
    a.seq.cmp(&b.seq)
}

fn sort_json(k: &Key, s: &SortField) -> Value {
    match (&k.value, s.out) { (KeyValue::None, _) => Value::Null, (KeyValue::Text(t), _) => json!(t), (KeyValue::Number(n), Out::Score) => json!(f32::from_bits(*n as u32)), (KeyValue::Number(n), Out::Float) => json!(key_f64(*n)), (KeyValue::Number(n), _) if matches!(s.by, By::Doc) => json!(n), (KeyValue::Number(n), _) => json!((*n ^ (1 << 63)) as i64) }
}

/// `_source` filtering: which fields to return with each hit.
pub struct SourceFilter { off: bool, include: Vec<String>, exclude: Vec<String> }
impl SourceFilter {
    pub fn parse(v: Option<&Value>) -> Res<Self> {
        let strings = |v: &Value| -> Res<Vec<String>> { match v { Value::String(s) => Ok(s.split(',').map(str::to_string).collect()), Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[_source] entries must be strings"))).collect(), Value::Null => Ok(vec![]), _ => Err(EsError::parse("malformed [_source]")) } };
        let mut f = SourceFilter { off: false, include: vec![], exclude: vec![] };
        match v {
            None | Some(Value::Null) | Some(Value::Bool(true)) => {}
            Some(Value::Bool(false)) => f.off = true,
            Some(Value::Object(o)) => for (k, v) in o { match k.as_str() { "includes" | "include" => f.include = strings(v)?, "excludes" | "exclude" => f.exclude = strings(v)?, _ => return Err(EsError::parse(format!("unknown key [{k}] in [_source]"))) } },
            Some(v) => f.include = strings(v)?,
        }
        Ok(f)
    }
    pub fn apply(&self, source: Value) -> Option<Value> {
        if self.off { return None }
        if self.include.is_empty() && self.exclude.is_empty() { return Some(source) }
        Some(self.walk(source, "", self.include.is_empty()).unwrap_or_else(|| json!({})))
    }
    fn walk(&self, v: Value, path: &str, included: bool) -> Option<Value> {
        match v {
            Value::Object(o) => {
                let was_empty = o.is_empty();
                let out: Map<String, Value> = o.into_iter().filter_map(|(k, v)| {
                    let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                    if self.exclude.iter().any(|x| glob(x, &p)) { return None }
                    let inc = included || self.include.iter().any(|x| glob(x, &p));
                    if !inc && !self.include.iter().any(|x| x.starts_with(&format!("{p}.")) || x.contains('*')) { return None }
                    Some((k, self.walk(v, &p, inc)?))
                }).collect();
                (included && (was_empty || path.is_empty()) || !out.is_empty()).then_some(Value::Object(out))
            }
            Value::Array(a) if a.iter().any(Value::is_object) => { let out: Vec<_> = a.into_iter().filter_map(|v| self.walk(v, path, included)).collect(); (included || !out.is_empty()).then_some(Value::Array(out)) }
            leaf => included.then_some(leaf),
        }
    }
}
/// `*` matches anything, including dots.
pub fn glob(pattern: &str, s: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == s,
        Some((head, rest)) => s.strip_prefix(head).is_some_and(|s| rest.is_empty() || (0..=s.len()).filter(|i| s.is_char_boundary(*i)).any(|i| glob(rest, &s[i..]))),
    }
}

/// Records matching a query, per segment. Skips deleted ones.
pub fn matching(searcher: &Searcher, q: &dyn Query) -> Res<Matches> {
    let c = Collect { sort: vec![], limit: 0, after: None, keep_all: true, need_score: false, min_score: None };
    let mut out: Matches = vec![vec![]; searcher.segment_readers().len()];
    for f in searcher.search(q, &c)? { out[f.segment as usize] = f.matches.unwrap_or_default() }
    Ok(out)
}

const KEYS: [&str; 17] = ["query", "from", "size", "sort", "_source", "aggs", "aggregations", "track_total_hits", "search_after", "post_filter", "min_score", "track_scores", "version", "seq_no_primary_term", "timeout", "explain", "profile"];

pub fn search(index: &Index, body: &Value) -> Res<Value> {
    let started = std::time::Instant::now();
    let o = body.as_object().ok_or_else(|| EsError::parse("the search body must be a JSON object"))?;
    if let Some(k) = o.keys().find(|k| !KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("microsearch doesn't support [{k}] in a search"))) }
    for k in ["explain", "profile"] { if o.get(k).is_some_and(|v| v != false) { return Err(EsError::unsupported(format!("[{k}]"))) } }
    let number = |k: &str, d: usize| -> Res<usize> { o.get(k).map_or(Ok(d), |v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::bad(format!("[{k}] parameter must be a whole number that isn't negative, but was {v}")))) };
    let (from, size) = (number("from", 0)?, number("size", 10)?);
    if from.saturating_add(size) > MAX_WINDOW { return Err(EsError::bad(format!("Result window is too large, from + size must be less than or equal to: [{MAX_WINDOW}] but was [{}]. Use [search_after] to page further.", from.saturating_add(size)))) }

    let (mapping, searcher) = (index.mapping(), index.searcher());
    let ctx = Ctx { mapping: &mapping, searcher: &searcher, now: chrono::Utc::now().timestamp_millis() };
    let query = ctx.query(o.get("query").filter(|q| !q.is_null()).unwrap_or(&json!({"match_all": {}})))?;
    let sort = parse_sort(o.get("sort"), &mapping)?;
    let after = o.get("search_after").map(|a| parse_after(a, &sort, &mapping, o.get("sort"))).transpose()?;
    if after.is_some() && from > 0 { return Err(EsError::bad("`from` parameter must be set to 0 when `search_after` is used.")) }
    let agg_spec = o.get("aggs").or(o.get("aggregations"));
    let post = o.get("post_filter").map(|f| ctx.query(f)).transpose()?;
    let filter = SourceFilter::parse(o.get("_source"))?;
    let min_score = o.get("min_score").map(|m| m.as_f64().map(|m| m as f32).ok_or_else(|| EsError::parse("[min_score] must be a number"))).transpose()?;
    let by_score = sort.is_empty();
    let show_score = by_score || o.get("track_scores").is_some_and(|t| t == true) || sort.iter().any(|s| matches!(s.by, By::Score));
    let mut collect = Collect { limit: if size == 0 { 0 } else { from + size }, after, keep_all: agg_spec.is_some(), need_score: (show_score && size > 0) || min_score.is_some(), min_score, sort };

    let mut fruits = searcher.search(&*query, &collect)?;
    let mut aggregations = None;
    if let Some(spec) = agg_spec {
        let mut matches: Matches = vec![vec![]; searcher.segment_readers().len()];
        for f in &mut fruits { matches[f.segment as usize] = f.matches.take().unwrap_or_default() }
        aggregations = Some(aggs::run(&ctx, spec, &matches)?);
    }
    if let Some(post) = post {
        collect.keep_all = false;
        let zero = tantivy::query::ConstScoreQuery::new(post, 0.0);
        let both = BooleanQuery::with_minimum_required_clauses(vec![(Occur::Must, query), (Occur::Must, Box::new(zero))], 0);
        fruits = searcher.search(&both, &collect)?;
    }
    let total: u64 = fruits.iter().map(|f| f.total).sum();
    let max_score = fruits.iter().map(|f| f.max_score).fold(0.0, f32::max);
    let mut hits: Vec<Hit> = fruits.into_iter().flat_map(|f| f.hits).collect();
    hits.sort_by(|a, b| compare(a, b, &collect.sort));

    let mut out = vec![];
    for h in hits.into_iter().skip(from).take(size) {
        let (id, source) = index.source(&searcher, h.addr)?;
        let mut hit = json!({"_index": index.name, "_id": id, "_score": if show_score { json!(h.score) } else { Value::Null }});
        let ff = searcher.segment_reader(h.addr.segment_ord).fast_fields();
        if o.get("version").is_some_and(|v| v == true) { hit["_version"] = json!(ff.u64(mapping::VERSION)?.first(h.addr.doc_id)) }
        if o.get("seq_no_primary_term").is_some_and(|v| v == true) { hit["_seq_no"] = json!(ff.u64(mapping::SEQ)?.first(h.addr.doc_id)); hit["_primary_term"] = json!(1) }
        if let Some(s) = filter.apply(source) { hit["_source"] = s }
        if !by_score { hit["sort"] = h.keys.iter().zip(&collect.sort).map(|(k, s)| sort_json(k, s)).collect() }
        out.push(hit);
    }
    let mut result = json!({"took": started.elapsed().as_millis() as u64, "timed_out": false, "_shards": {"total": 1, "successful": 1, "skipped": 0, "failed": 0}, "hits": {"total": {"value": total, "relation": "eq"}, "max_score": if show_score && !out.is_empty() { json!(max_score) } else { Value::Null }, "hits": out}});
    if o.get("track_total_hits").is_some_and(|t| t == false) { result["hits"].as_object_mut().unwrap().shift_remove("total"); }
    if let Some(a) = aggregations { result["aggregations"] = a }
    Ok(result)
}

pub fn count(index: &Index, query: Option<&Value>) -> Res<u64> {
    let (mapping, searcher) = (index.mapping(), index.searcher());
    let ctx = Ctx { mapping: &mapping, searcher: &searcher, now: chrono::Utc::now().timestamp_millis() };
    let Some(q) = query.filter(|q| !q.is_null()) else { return Ok(searcher.num_docs()) };
    let c = Collect { sort: vec![], limit: 0, after: None, keep_all: false, need_score: false, min_score: None };
    Ok(searcher.search(&*ctx.query(q)?, &c)?.iter().map(|f| f.total).sum())
}

pub fn date_or_number(ty: &Type, v: i64) -> Option<String> { match ty { Type::Date(_) => Some(dates::format(v)), Type::Bool => Some((v != 0).to_string()), _ => None } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn number_keys_keep_their_order() {
        let f = [f64::NEG_INFINITY, -2.5, -0.1, 0.0, 0.1, 7.0, f64::INFINITY];
        assert!(f.windows(2).all(|w| f64_key(w[0]) < f64_key(w[1])) && f.iter().all(|v| key_f64(f64_key(*v)) == *v));
        assert!(i64_key(i64::MIN) < i64_key(-1) && i64_key(-1) < i64_key(0) && i64_key(0) < i64_key(i64::MAX));
    }
    #[test]
    fn source_filtering() {
        let doc = json!({"a": 1, "b": {"c": 2, "d": 3}, "l": [{"x": 1, "y": 2}], "e": {}});
        let f = |v: Value| SourceFilter::parse(Some(&v)).unwrap().apply(doc.clone());
        assert_eq!(f(json!(["a", "b.c"])), Some(json!({"a": 1, "b": {"c": 2}})));
        assert_eq!(f(json!("b")), Some(json!({"b": {"c": 2, "d": 3}})));
        assert_eq!(f(json!({"excludes": ["b.*", "l.y"]})), Some(json!({"a": 1, "l": [{"x": 1}], "e": {}})));
        assert_eq!(f(json!("nope")), Some(json!({})));
        assert_eq!(f(json!(false)), None);
    }
    #[test]
    fn globs() { assert!(glob("a*c", "abbc") && glob("*", "") && glob("*.id", "x.y.id") && !glob("a*c", "abcd")); }
}

/// Ids of every record matching a query.
pub fn ids(index: &Index, query: &Value) -> Res<Vec<String>> {
    index.refresh()?;
    let (mapping, searcher) = (index.mapping(), index.searcher());
    let ctx = Ctx { mapping: &mapping, searcher: &searcher, now: chrono::Utc::now().timestamp_millis() };
    let mut out = vec![];
    for (seg, docs) in matching(&searcher, &*ctx.query(query)?)?.into_iter().enumerate() {
        for d in docs { out.push(index.source(&searcher, DocAddress::new(seg as u32, d))?.0) }
    }
    Ok(out)
}
