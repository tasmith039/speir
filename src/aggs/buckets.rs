//! Aggregations that split records into buckets by ranges, periods, queries and where they are.
use super::values::{Col, Lead, One, Shown, Wanted, objects_of, record_of, records_of};
use super::*;
use crate::dates::{self, Format, Unit};
use crate::docs::Among;
use crate::mapping::{FieldDef, Precision, Type};
use crate::nested::Objects;
use crate::numbers::java_number;
use crate::query::narrow;
use crate::ranges::Span;
use crate::zones::{Periods, Step, Zone};
use std::collections::BTreeMap;
use std::sync::Arc;
use tantivy::Searcher;
use tantivy::query::{EnableScoring, Query};

/// Hashes numbers a few times as fast as Rust's own hasher does. It starts from a random number, so nobody can make up values
/// that all end up in the same place.
#[derive(Clone, Copy)]
pub struct Quick(u64);
impl Quick { pub fn new() -> Quick { Quick(std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), 0)) } }
impl std::hash::BuildHasher for Quick { type Hasher = Quick; fn build_hasher(&self) -> Quick { *self } }
impl std::hash::Hasher for Quick {
    #[inline] fn write_u64(&mut self, v: u64) { let m = u128::from(self.0 ^ v) * 0x9E37_79B9_7F4A_7C15; self.0 = m as u64 ^ (m >> 64) as u64 }
    #[inline] fn write_usize(&mut self, v: usize) { self.write_u64(v as u64) }
    #[inline] fn write(&mut self, all: &[u8]) { for c in all.chunks(8) { let mut v = [0; 8]; v[..c.len()].copy_from_slice(c); self.write_u64(u64::from_le_bytes(v)) } }
    #[inline] fn finish(&self) -> u64 { self.0 }
}

/// Numbers values from 0, in the order they first come up. Quick when the same few keep coming back, as months do.
pub struct Numbered { pub values: Vec<u64>, all: HashMap<u64, u32, Quick>, recent: [(u64, u32); 256] }
impl Numbered {
    pub fn new() -> Self { Numbered { values: vec![], all: HashMap::with_hasher(Quick::new()), recent: [(0, u32::MAX); 256] } }
    pub fn of(&mut self, value: u64) -> usize {
        let recent = &mut self.recent[(value.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 56) as usize];
        if recent.0 != value || recent.1 == u32::MAX {
            let n = *self.all.entry(value).or_insert_with(|| { self.values.push(value); self.values.len() as u32 - 1 });
            *recent = (value, n);
        }
        recent.1 as usize
    }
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

/// A calendar unit by any of its names.
pub fn unit(s: &str) -> Option<Unit> {
    Some(match s { "year" | "1y" => Unit::Year, "quarter" | "1q" => Unit::Quarter, "month" | "1M" => Unit::Month, "week" | "1w" => Unit::Week, "day" | "1d" => Unit::Day, "hour" | "1h" => Unit::Hour, "minute" | "1m" => Unit::Minute, "second" | "1s" => Unit::Second, _ => return None })
}
pub fn unit_name(u: Unit) -> &'static str { match u { Unit::Year => "year", Unit::Quarter => "quarter", Unit::Month => "month", Unit::Week => "week", Unit::Day => "day", Unit::Hour => "hour", Unit::Minute => "minute", Unit::Second => "second", Unit::Milli => "millisecond" } }
/// `90s`, `12h` or `30d` in milliseconds.
pub fn duration(s: &str) -> Option<i64> {
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let unit: i64 = match &s[split..] { "ms" => 1, "s" => 1000, "m" => 60_000, "h" => 3_600_000, "d" => 86_400_000, _ => return None };
    s[..split].parse::<i64>().ok()?.checked_mul(unit)
}

/// How to split numbers up evenly: the bucket each is in, what comes after a bucket, and what one looks like.
struct Even<'k> { key: &'k dyn Fn(f64) -> i64, next: &'k dyn Fn(i64) -> Option<i64>, head: &'k dyn Fn(i64) -> Value, inside: &'k dyn Fn(i64) -> bool, bounds: (Option<i64>, Option<i64>), hard: (Option<f64>, Option<f64>), periods: Option<&'k Periods> }

impl Agg<'_> {
    pub fn missing(&self) -> Res<Value> {
        self.check(&["field", "missing", "value_type", "script"])?;
        let has = self.columns(&self.fields(self.body)?)?;
        self.bucket(json!({}), &keep(self.docs, |s, d| !has[s].has(d)), self.seen)
    }

    /// Which of the records match each query, or only how many.
    pub fn matching(&self, queries: &[&Value], keep: bool) -> Res<Vec<(u64, Matches)>> {
        if let Level::Objects { path, first } = self.level { return self.objects_matching(queries, path, first) }
        let mut spans = self.over.spans.iter();
        let work = self.over.each(|c| {
            let docs = &self.docs[spans.next().expect("one for each index").clone()];
            let among: Arc<dyn Query> = Arc::new(Among(Arc::new(c.searcher.segment_readers().iter().map(|r| r.segment_id()).zip(docs.iter().cloned()).collect())));
            queries.iter().map(|q| Ok((c.searcher, c.query(q).map_err(crate::query::bare)?, docs, among.clone()))).collect::<Res<Vec<_>>>()
        })?;
        let found = parallel(work.into_iter().flatten().collect(), len(self.docs) > 20_000, |(searcher, q, docs, among)| matches_among(searcher, q, docs, &among, keep));
        let mut out: Vec<(u64, Matches)> = vec![(0, vec![]); queries.len()];
        for (i, f) in found.into_iter().enumerate() { let (b, (n, docs)) = (&mut out[i % queries.len()], f?); b.0 += n; b.1.extend(docs) }
        Ok(out)
    }
    fn objects_matching(&self, queries: &[&Value], path: &str, first: &[Rc<Vec<u32>>]) -> Res<Vec<(u64, Matches)>> {
        queries.iter().map(|q| {
            let mut spans = self.over.spans.iter();
            let found: Matches = self.over.each(|c| {
                let test = c.test(path, q)?;
                let mut out = vec![];
                for (s, reader) in spans.next().expect("one for each index").clone().zip(c.searcher.segment_readers()) {
                    let (objects, mut kept, mut record) = (Objects::open(&test, None, reader)?, self.docs[s].empty_like(), 0);
                    for o in &self.docs[s] { record = record_of(&first[s], o, record); if objects.score(record, i64::from(o - first[s][record as usize])).is_some() { kept.push(o) } }
                    objects.check()?;
                    out.push(kept);
                }
                Ok(out)
            })?.into_iter().flatten().collect();
            Ok((len(&found), found))
        }).collect()
    }
    fn of_matching(&self, (n, docs): (u64, Matches)) -> Res<Value> {
        if self.subs.is_some() { return self.bucket(json!({}), &docs, self.seen) }
        self.over.count_buckets(1)?;
        Ok(json!({"doc_count": n}))
    }
    pub fn filter(&self) -> Res<Value> { self.of_matching(self.matching(&[self.body], self.subs.is_some())?.remove(0)) }
    pub fn filters(&self) -> Res<Value> {
        self.check(&["filters", "other_bucket", "other_bucket_key", "keyed"])?;
        let empty = || EsError::bad("[filters] cannot be empty.");
        let (names, queries): (Option<Vec<&String>>, Vec<&Value>) = match self.body.get("filters") {
            Some(Value::Object(o)) => { let mut all: Vec<_> = o.iter().collect(); all.sort_by(|a, b| a.0.cmp(b.0)); let (n, q) = all.into_iter().unzip(); (Some(n), q) }
            Some(Value::Array(a)) => (None, a.iter().collect()),
            None => return Err(empty()),
            _ => return Err(EsError::parse("[filters] needs [filters]")),
        };
        if queries.is_empty() { return Err(empty()) }
        let other = match self.body.get("other_bucket_key") { None | Some(Value::Null) => self.yes("other_bucket")?.then_some("_other_"), Some(k) => Some(k.as_str().ok_or_else(|| EsError::parse("[other_bucket_key] must be text"))?) };
        let found = self.matching(&queries, self.subs.is_some() || other.is_some())?;
        let rest = other.map(|_| { let mut at: Vec<Vec<_>> = found.iter().map(|(_, m)| m.iter().map(|d| d.iter().peekable()).collect()).collect(); let rest = keep(self.docs, |s, d| { let mut any = false; for f in &mut at { while f[s].next_if(|x| *x < d).is_some() {} any |= f[s].peek() == Some(&d) } !any }); (len(&rest), rest) });
        let mut buckets = vec![];
        for (i, f) in found.into_iter().enumerate() { buckets.push((names.as_ref().map_or_else(String::new, |n| n[i].clone()), self.of_matching(f)?)) }
        if let (Some(k), Some(rest)) = (other, rest) { buckets.push((k.to_string(), self.of_matching(rest)?)) }
        let keyed = names.is_some() && (self.body.get("keyed").is_none_or(Value::is_null) || self.yes("keyed")?);
        if names.is_some() && !keyed { for (name, b) in &mut buckets { b["key"] = json!(name) } }
        self.list(json!({}), buckets, keyed)
    }
    pub fn adjacency_matrix(&self) -> Res<Value> {
        self.check(&["filters", "separator"])?;
        let filters = self.body["filters"].as_object().ok_or_else(|| EsError::parse("[adjacency_matrix] needs [filters], an object with a query for each name"))?;
        let between = match self.body.get("separator") { None | Some(Value::Null) => "&", Some(s) => s.as_str().ok_or_else(|| EsError::parse("[separator] must be text"))? };
        let mut named: Vec<(&String, &Value)> = filters.iter().collect();
        named.sort_by(|a, b| a.0.cmp(b.0));
        if named.is_empty() { return Err(EsError::bad("[filters] cannot be empty.")) }
        if named.len() > 100 { return Err(EsError::bad(format!("Number of filters is too large, must be less than or equal to: [100] but was [{}].", named.len()))) }
        let found = self.matching(&named.iter().map(|n| n.1).collect::<Vec<_>>(), true)?;
        let mut groups: Vec<(String, Matches)> = vec![];
        for (i, (n, (_, docs))) in named.iter().zip(&found).enumerate() {
            for (other, (_, more)) in named.iter().zip(&found).skip(i + 1) { groups.push((format!("{}{between}{}", n.0, other.0), docs.iter().zip(more).map(|(a, b)| a.both(b)).collect())) }
        }
        groups.extend(named.iter().zip(found).map(|(n, (_, docs))| (n.0.clone(), docs)));
        groups.retain(|(_, d)| len(d) > 0);
        groups.sort_by(|a, b| a.0.cmp(&b.0));
        let buckets = groups.iter().map(|(k, d)| Ok((k.clone(), self.bucket(json!({"key": k}), d, self.seen)?))).collect::<Res<_>>()?;
        self.list(json!({}), buckets, false)
    }

    pub fn global(&self) -> Res<Value> {
        if !self.body.as_object().is_some_and(Map::is_empty) { return Err(EsError::parse(format!("[global] has no options, but there are some in [{}]", self.name))) }
        if !self.within.is_empty() { return Err(EsError::bad(format!("Aggregation [{}] cannot have a global sub-aggregation [{}]. Global aggregations can only be defined as top level aggregations", self.within[self.within.len() - 1].name, self.name))) }
        self.bucket_at(json!({}), &*self.over.everything(true)?, self.seen, &Level::Records, true, None)
    }
    pub fn nested(&self) -> Res<Value> {
        self.check(&["path"])?;
        let path = self.body.get("path").and_then(Value::as_str).ok_or_else(|| EsError::parse(format!("Missing [path] field for nested aggregation [{}]", self.name)))?;
        let first = self.over.first_objects(path)?;
        let is_in = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('.'));
        let docs = match self.level.path() {
            None => objects_of(self.docs, &first),
            Some(out) if is_in(path, out) => {
                let around = self.over.around(path, out)?;
                self.docs.iter().zip(&around).map(|(docs, around)| {
                    let (mut kept, mut docs) = (Docs::new(around.len() as u32), docs.iter().peekable());
                    for (o, a) in (0..).zip(around.iter()) { while docs.next_if(|d| d < a).is_some() {} if docs.peek() == Some(a) { kept.push(o) } }
                    kept
                }).collect()
            }
            // Elasticsearch then goes by how the objects happen to lie beside each other.
            Some(out) if path != out && self.over.ctxs.iter().any(|c| c.mapping.is_nested(path)) => return Err(EsError::unsupported(format!("a [nested] aggregation on [{path}] inside one on [{out}], which it isn't in"))),
            // An object isn't in itself.
            Some(_) => first.iter().map(|f| Docs::new(*f.last().unwrap_or(&0))).collect(),
        };
        self.bucket_at(json!({}), &docs, self.seen, &Level::Objects { path: path.into(), first }, self.whole, None)
    }
    pub fn reverse_nested(&self) -> Res<Value> {
        self.check(&["path"])?;
        let Level::Objects { path, first } = self.level else { return Err(EsError::bad(format!("Reverse nested aggregation [{}] can only be used inside a [nested] aggregation", self.name))) };
        match self.body.get("path").filter(|p| !p.is_null()) {
            None => self.bucket_at(json!({}), &records_of(self.docs, first), self.seen, &Level::Records, self.whole, None),
            Some(p) if p == path => self.bucket(json!({}), self.docs, self.seen),
            Some(Value::String(p)) if path.strip_prefix(p.as_str()).is_some_and(|r| r.starts_with('.')) && self.over.ctxs.iter().any(|c| c.mapping.is_nested(p)) => {
                let around = self.over.around(path, p)?;
                let first = self.over.first_objects(p)?;
                let docs = self.docs.iter().zip(&around).zip(&first).map(|((docs, around), first)| { let mut out = Docs::new(*first.last().unwrap_or(&0)); for o in docs { out.push(around[o as usize]) } out }).collect::<Matches>();
                self.bucket_at(json!({}), &docs, self.seen, &Level::Objects { path: p.clone(), first }, self.whole, None)
            }
            Some(p) => Err(EsError::bad(format!("Reverse nested path [{}] is not a parent of the current nested scope [{path}]", p.as_str().unwrap_or_default()))),
        }
    }

    /// Only the records with the best scores.
    pub fn sampler(&self) -> Res<Value> {
        let diverse = self.kind == "diversified_sampler";
        self.check(if diverse { &["shard_size", "field", "max_docs_per_value", "execution_hint", "script"] } else { &["shard_size"] })?;
        if self.subs.is_none() { return Err(EsError::bad("Sampler aggregation must be used with child aggregations.")) }
        let size = self.whole_number("shard_size", 1)?.unwrap_or(100);
        let most = self.whole_number("max_docs_per_value", 1)?.unwrap_or(1);
        let values = if diverse {
            let w = self.fields(self.body)?;
            let mut of = w.fields.iter();
            self.over.each(|_| match of.next().and_then(Option::as_ref) { Some(f) if f.ty == Type::Ip => Err(self.wrong(f)), _ => Ok(()) })?;
            let cols = self.columns(&w)?;
            // For those without a value it takes the one that the record before had.
            if w.worked.is_some() && cols.iter().zip(self.docs).any(|(c, docs)| docs.iter().any(|d| !c.has(d))) { return Err(EsError::unsupported(format!("[script] in [{}] when it has no value for some records", self.name))) }
            Some(cols)
        } else { None };
        let mut kept = nothing_like(self.docs);
        for (c, span) in self.over.of.iter().zip(&self.over.spans) {
            let mut all: Vec<(f32, usize, u32)> = vec![];
            // Of those with the same score, the one that was added first comes first.
            let added = c.ctx.searcher.segment_readers().iter().map(|r| r.fast_fields().u64(crate::mapping::SEQ)).collect::<tantivy::Result<Vec<_>>>()?;
            let when = |s: usize, d: u32| if matches!(self.level, Level::Records) { added[s - span.start].first(d).unwrap_or(0) } else { 0 };
            // Elasticsearch counts those without a value among the ones with the first word of all, or with 0.
            let mut none = None;
            for col in values.iter().flat_map(|v| &v[span.clone()]) { let first = match &*col.col { Col::Text(w) if w.len() > 0 => One::Text(w.text(0)?), Col::Int(..) | Col::Float(_) => One::float(0.0), _ => continue }; if none.as_ref().is_none_or(|n| first < *n) { none = Some(first) } }
            crate::search::each_score(c, &self.docs[span.clone()], self.level, span.start, self.whole, |s, d, score| all.push((score, s, d)))?;
            all.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| when(a.1, a.2).cmp(&when(b.1, b.2))).then((a.1, a.2).cmp(&(b.1, b.2))));
            let mut best = vec![];
            let mut times: HashMap<Option<One>, usize> = HashMap::new();
            for (_, s, d) in all {
                if best.len() == size { break }
                if let Some(cols) = &values {
                    let mut own = vec![];
                    match &*cols[s].col { Col::Text(w) => for o in w.of(d) { own.push(One::Text(w.text(o)?)) }, _ => { let mut v = vec![]; cols[s].of_f64(d, &mut v); own.extend(v.into_iter().map(One::float)) } }
                    if own.len() > 1 { return Err(EsError::bad("Sample diversifying key must be a single valued-field").alone()) }
                    let n = times.entry(own.pop().or_else(|| none.clone())).or_default();
                    if *n == most { continue }
                    *n += 1;
                }
                best.push((s, d));
            }
            best.sort_unstable();
            for (s, d) in best { kept[s].push(d) }
        }
        self.bucket(json!({}), &kept, self.seen)
    }
    pub fn random_sampler(&self) -> Res<Value> {
        self.check(&["probability", "seed", "shard_seed"])?;
        let p = self.number("probability")?.ok_or_else(|| EsError::bad(format!("[random_sampler] aggregation [{}] must have [probability] set", self.name)))?;
        if p <= 0.0 { return Err(EsError::parse(format!("[probability] must be greater than 0.0, was [{p:?}]"))) }
        if !(p > 0.0 && p <= 0.5 || p == 1.0) { return Err(EsError::parse(format!("[probability] must be between 0.0 and 0.5 or exactly 1.0, was [{p:?}]"))) }
        if self.subs.is_none() { return Err(EsError::bad(format!("[random_sampler] aggregation [{}] must have sub-aggregations", self.name))) }
        if !self.within.is_empty() { return Err(EsError::bad(format!("[random_sampler] aggregation [{}] does not support being a sub-aggregation", self.name))) }
        // Counting them all is quick, and right.
        if p < 1.0 { return Err(EsError::unsupported("a [random_sampler] with a [probability] below 1. Leave it out: Speir counts every record")) }
        self.bucket(json!({"seed": self.number("seed")?.unwrap_or(0.0) as i64, "probability": p}), self.docs, self.seen)
    }

    pub fn range(&self) -> Res<Value> {
        let dates = self.kind == "date_range";
        self.check(if dates { &["field", "ranges", "keyed", "format", "missing", "time_zone", "value_type", "script"] } else { &["field", "ranges", "keyed", "format", "missing", "value_type", "script"] })?;
        let w = self.number_fields(self.body)?;
        let (cols, shown) = (self.columns(&w)?, self.shown(&w, Lead::First)?);
        let ranges = self.body.get("ranges").map_or(Ok(&[][..]), |r| r.as_array().map(Vec::as_slice).ok_or_else(|| EsError::parse(format!("[{}] needs [ranges], a list", self.kind))))?;
        if ranges.is_empty() { return Err(EsError::bad(format!("No [ranges] specified for the [{}] aggregation", self.name))) }
        let zone = self.zone(self.body)?;
        // Numbers with less precision are compared as they're stored.
        let stored = |v: f64| match w.fields.iter().flatten().next().map(|f| &f.ty) { Some(Type::Float(p @ (Precision::Single | Precision::Half))) => p.of(v), _ => v };
        let mut buckets = vec![];
        for r in ranges {
            if let Some(k) = r.as_object().ok_or_else(|| EsError::parse("each range must be an object"))?.keys().find(|k| !["from", "to", "key"].contains(&k.as_str())) { return Err(EsError::parse(format!("[{}] unknown field [{k}]", self.kind))) }
            let edge = |ctx: &Ctx, f: &Option<Arc<FieldDef>>, k: &str| -> Res<Option<f64>> {
                match r.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(v @ (Value::String(_) | Value::Number(_))) if f.as_ref().map_or(dates, |f| f.date().is_some()) && (dates || v.is_string()) => {
                        // A number is written in the field's format too, such as a year.
                        let s = &v.as_str().map_or_else(|| (v.as_f64().unwrap_or(0.0) as i64).to_string(), str::to_string);
                        let formats: &[Format] = match &shown { Some(Shown::Date(f, _)) => f, _ => &[] };
                        Ok(Some(dates::parse_math_in(s, formats, ctx.now, false, zone.as_deref()).map_err(EsError::alone)?.ms as f64))
                    }
                    Some(v @ (Value::String(_) | Value::Number(_))) => values::number(v).map(Some).ok_or_else(|| EsError::new(400, "number_format_exception", format!("For input string: {v}")).alone()),
                    Some(_) => Err(EsError::parse(format!("[{k}] must be a number"))),
                }
            };
            let mut of = w.fields.iter();
            let edges = self.over.each(|c| { let f = of.next().expect("one for each index"); Ok((edge(c, f, "from")?, edge(c, f, "to")?)) })?;
            let (from, to) = edges[0];
            if edges.iter().any(|e| *e != edges[0]) { return Err(EsError::unsupported(format!("[{}], whose ranges aren't the same in each of these indexes", self.name))) }
            let (low, high) = (from.map(stored), to.map(stored));
            let inside = |v: f64| low.is_none_or(|a| v >= a) && high.is_none_or(|b| v < b);
            let mut found = nothing_like(self.docs);
            for ((col, docs), found) in cols.iter().zip(self.docs).zip(&mut found) { col.each_f64(docs, |d, v| if inside(v) { found.push(d) }) }
            let show = |v: Option<f64>| v.map_or("*".into(), |v| shown.as_ref().map_or_else(|| java_number(v), |s| s.text(v)));
            let key = r["key"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}-{}", show(from), show(to)));
            let mut head = json!({});
            for (k, v) in [("from", from), ("to", to)] { if let Some(v) = v { head[k] = json!(v); if let Some(s) = &shown { head[format!("{k}_as_string")] = if let Shown::Plain = s { s.json(v) } else { json!(s.text(v)) } } } }
            buckets.push(((from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY)), key, head, found));
        }
        buckets.sort_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
        let keyed = self.yes("keyed")?;
        let buckets = buckets.into_iter().map(|(_, key, mut head, docs)| { if !keyed { head["key"] = json!(key) } Ok((key, self.bucket(head, &docs, self.seen)?)) }).collect::<Res<_>>()?;
        self.list(json!({}), buckets, keyed)
    }

    /// Records by the bucket they're in. A record can be in several.
    fn grouped(&self, w: &Wanted, key: &dyn Fn(f64) -> i64, inside: &dyn Fn(i64) -> bool, even: Option<&Even>) -> Res<BTreeMap<i64, Matches>> {
        let (mut numbered, mut groups): (_, Vec<Matches>) = (Numbered::new(), vec![]);
        let floats = w.fields.iter().zip(&self.over.spans).flat_map(|(f, s)| { let float = matches!(f.as_deref(), Some(FieldDef { ty: Type::Range(Span::Float { .. }), .. })); s.clone().map(move |_| float) }).collect::<Vec<_>>();
        for (s, (col, docs)) in self.columns(w)?.iter().zip(self.docs).enumerate() {
            if let (Col::Spans(spans), Some(even)) = (&*col.col, even) {
                let end = |e: i64| if floats[s] { crate::ranges::float_of(crate::ranges::End::from(e as u64 ^ (1 << 63))) } else { e as f64 };
                for d in docs {
                    // Every bucket that a range has a part in, once for each record.
                    let mut last = None;
                    for (low, high) in spans.of(d) {
                        let (from, to) = (even.hard.0.map_or(end(low), |h| end(low).max(h)), even.hard.1.map_or(end(high), |h| end(high).min(h)));
                        if even.periods.is_some() && (from == i64::MIN as f64 || to == i64::MAX as f64) { return Err(EsError::new(400, "too_many_buckets_exception", format!("[{}] has a range without an end, which is in more buckets than there can be. Use [hard_bounds]", self.name))) }
                        let (first, until) = (key(from), key(to));
                        let mut at = last.map_or(Some(first), |l| if l >= first { (even.next)(l) } else { Some(first) });
                        while let Some(k) = at.filter(|k| *k <= until) {
                            if groups.len() > most_buckets() { self.over.count_buckets(groups.len())? }
                            let n = numbered.of(k as u64);
                            if n == groups.len() { groups.push(nothing_like(self.docs)) }
                            groups[n][s].push(d);
                            last = Some(k);
                            at = (even.next)(k);
                        }
                    }
                }
                continue
            }
            col.each_f64(docs, |d, v| {
                let k = key(v);
                if groups.len() > most_buckets() || !inside(k) { return }
                let n = numbered.of(k as u64);
                if n == groups.len() { groups.push(nothing_like(self.docs)) }
                groups[n][s].push(d)
            });
            if groups.len() > most_buckets() { self.over.count_buckets(groups.len())? }
        }
        Ok(numbered.values.iter().map(|k| *k as i64).zip(groups).collect())
    }
    /// A bucket for each group, and empty ones between them when those are wanted.
    fn group(&self, w: &Wanted, even: Even) -> Res<Value> {
        let min = self.least()?.unwrap_or(0);
        let order = self.order(&[("_key".into(), false)])?;
        let mut groups = self.grouped(w, even.key, even.inside, Some(&even))?;
        let empty = nothing_like(self.docs);
        let mut buckets = vec![];
        let mut add = |k: i64, m: &Matches| -> Res<()> {
            self.gap.set(len(m) == 0);
            let head = (even.head)(k);
            let having = self.over.having(m);
            let seen = if having.contains(&true) { &having } else { self.seen };
            let b = self.bucket_at(head, m, seen, self.level, self.whole, even.periods.map(|p| (p, k)))?;
            let name = b["key_as_string"].as_str().map(str::to_string).unwrap_or_else(|| b["key"].as_i64().map_or_else(|| java_number(b["key"].as_f64().unwrap_or(0.0)), |n| n.to_string()));
            buckets.push((name, b));
            Ok(())
        };
        // The first and last one there have to be, though there may be nothing in them.
        let (low, high) = if min == 0 { even.bounds } else { (None, None) };
        let mut expected = low.filter(|_| high.is_some() || !groups.is_empty());
        let last = groups.last_key_value().map(|(k, _)| *k).into_iter().chain(high.filter(|_| low.is_some() || !groups.is_empty())).max();
        while let Some((k, m)) = groups.pop_first() {
            while min == 0 && let Some(e) = expected.filter(|e| *e < k) { add(e, &empty)?; expected = (even.next)(e) }
            if len(&m) >= min { add(k, &m)? }
            expected = (even.next)(k).filter(|_| min == 0);
        }
        while let (Some(e), Some(last)) = (expected, last) && e <= last { add(e, &empty)?; expected = (even.next)(e) }
        let buckets = self.sorted(buckets, &order)?;
        self.list(json!({}), buckets, self.yes("keyed")?)
    }

    pub fn histogram(&self) -> Res<Value> {
        self.check(&["field", "interval", "min_doc_count", "offset", "format", "missing", "keyed", "order", "extended_bounds", "hard_bounds", "value_type", "script"])?;
        let step = match self.number("interval")? { None => return Err(EsError::bad("interval must be positive, got: 0.0")), Some(i) if i > 0.0 => i, _ => return Err(EsError::parse(format!("[interval] must be >0 for histogram aggregation [{}]", self.name))) };
        let offset = self.number("offset")?.unwrap_or(0.0);
        let bounds = |k: &str| -> Res<(Option<f64>, Option<f64>)> {
            let Some(b) = self.body.get(k).filter(|b| !b.is_null()) else { return Ok((None, None)) };
            self.check_in(b, &["min", "max"])?;
            let of = |side: &str| match b.get(side) { None | Some(Value::Null) => Ok(None), Some(v) => values::number(v).filter(|v| v.is_finite()).map(Some).ok_or_else(|| EsError::parse(format!("[double_bounds] failed to parse field [{side}]"))) };
            let (min, max) = (of("min")?, of("max")?);
            if let (Some(a), Some(b)) = (min, max) && a > b { return Err(EsError::parse("[double_bounds] failed to parse field [max]")) }
            Ok((min, max))
        };
        let (wide, hard) = (bounds("extended_bounds")?, bounds("hard_bounds")?);
        if hard.0.zip(wide.0).is_some_and(|(h, e)| e < h) || hard.1.zip(wide.1).is_some_and(|(h, e)| e > h) {
            let show = |(a, b): (Option<f64>, Option<f64>)| { let one = |v: Option<f64>| v.map(java_number).unwrap_or_default(); format!("{}--{}", one(a), one(b)) };
            return Err(EsError::bad(format!("Extended bounds have to be inside hard bounds, hard bounds: [{}], extended bounds: [{}]", show(hard), show(wide))))
        }
        let w = self.number_fields(self.body)?;
        let shown = self.shown(&w, Lead::First)?;
        let key = |v: f64| ((v - offset) / step).floor() as i64;
        self.group(&w, Even {
            key: &key, next: &|k| k.checked_add(1), periods: None, hard, bounds: (wide.0.map(key), wide.1.map(key)),
            inside: &|k| { let v = k as f64 * step + offset; hard.0.is_none_or(|m| v >= m) && hard.1.is_none_or(|m| v <= m) },
            head: &|k| { let key = k as f64 * step + offset; let mut h = json!({"key": key}); if let Some(s) = &shown { h["key_as_string"] = json!(s.text(key)) } h },
        })
    }

    /// The first moment of a bucket, as it's shown.
    fn date_head(&self, shown: &Option<Shown>, k: i64) -> Value { match shown { Some(s) => json!({"key_as_string": s.text(k as f64), "key": k}), None => json!({"key": k}) } }
    pub fn date_histogram(&self) -> Res<Value> {
        self.check(&["field", "calendar_interval", "fixed_interval", "min_doc_count", "format", "missing", "keyed", "order", "offset", "time_zone", "extended_bounds", "hard_bounds", "value_type", "script"])?;
        let w = self.number_fields(self.body)?;
        let shown = self.shown(&w, Lead::FirstMapped)?;
        let periods = self.periods(self.body)?;
        let bounds = |k: &str| -> Res<(Option<i64>, Option<i64>)> {
            let Some(b) = self.body.get(k).filter(|b| !b.is_null()) else { return Ok((None, None)) };
            self.check_in(b, &["min", "max"])?;
            let of = |side: &str| match b.get(side) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Number(n)) => Ok(Some(n.as_i64().unwrap_or(n.as_f64().unwrap_or(0.0) as i64))),
                Some(Value::String(s)) => { let formats: &[Format] = match &shown { Some(Shown::Date(f, _)) => f, _ => &[] }; Ok(Some(dates::parse_math_in(s, formats, self.over.ctxs[0].now, false, Some(&periods.zone)).map_err(EsError::alone)?.ms)) }
                Some(_) => Err(EsError::parse(format!("[{k}] failed to parse field [{side}]"))),
            };
            let (min, max) = (of("min")?, of("max")?);
            if let (Some(a), Some(b)) = (min, max) && a > b { return Err(EsError::bad(format!("[{k}.min][{a}] cannot be greater than [{k}.max][{b}] for histogram aggregation [{}]", self.name))) }
            // Which period they're in doesn't depend on the offset, which is added afterwards.
            let plain = Periods { offset: 0, zone: periods.zone.clone(), ..periods };
            let start = |m: i64| plain.floor(m).saturating_add(periods.offset);
            Ok((min.map(start), max.map(start)))
        };
        let (wide, hard) = (bounds("extended_bounds")?, bounds("hard_bounds")?);
        if hard.0.zip(wide.0).is_some_and(|(h, e)| e < h) || hard.1.zip(wide.1).is_some_and(|(h, e)| e > h) {
            let show = |k: &str| { let one = |side: &str| self.body[k].get(side).and_then(crate::mapping::plain_text).unwrap_or_default(); format!("{}--{}", one("min"), one("max")) };
            return Err(EsError::bad(format!("Extended bounds have to be inside hard bounds, hard bounds: [{}], extended bounds: [{}]", show("hard_bounds"), show("extended_bounds"))))
        }
        self.group(&w, Even { key: &|v| periods.floor(v as i64), next: &|k| periods.next(k), periods: Some(&periods), hard: (hard.0.map(|h| h as f64), hard.1.map(|h| h as f64)), bounds: wide, inside: &|k| hard.0.is_none_or(|m| k >= m) && hard.1.is_none_or(|m| k < m), head: &|k| self.date_head(&shown, k) })
    }
    /// The periods that a request asks for, with their time zone and offset.
    pub fn periods(&self, body: &Value) -> Res<Periods> {
        let text = |k: &str| match body.get(k) { None | Some(Value::Null) => Ok(None), Some(v) => v.as_str().map(Some).ok_or_else(|| EsError::parse(format!("[{}] failed to parse field [{k}]", self.kind))) };
        let step = match (text("calendar_interval")?, text("fixed_interval")?) {
            (Some(c), None) => Step::Unit(unit(c).ok_or_else(|| EsError::parse(format!("The supplied interval [{c}] could not be parsed as a calendar interval.")))?),
            (None, Some(x)) => Step::Fixed(duration(x).filter(|s| *s > 0).ok_or_else(|| EsError::parse(format!("failed to parse setting [date_histogram.fixedInterval] with value [{x}] as a time value: unit is missing or unrecognized")))?),
            (None, None) => return Err(EsError::bad("Invalid interval specified, must be non-null and non-empty").alone()),
            _ => return Err(EsError::parse("Cannot use [fixed_interval] with [calendar_interval] configuration option.")),
        };
        let offset = match body.get("offset") {
            None | Some(Value::Null) => 0,
            Some(Value::String(s)) => { let (sign, rest) = match s.strip_prefix('-') { Some(r) => (-1, r), None => (1, s.strip_prefix('+').unwrap_or(s)) }; if rest == "0" { 0 } else { sign * duration(rest).ok_or_else(|| EsError::parse(format!("failed to parse setting [offset] with value [{s}] as a time value: unit is missing or unrecognized")))? } }
            Some(v) => v.as_i64().ok_or_else(|| EsError::parse("[offset] must be a whole number of milliseconds, or text such as [+6h]"))?,
        };
        Ok(Periods { step, zone: self.zone(body)?.unwrap_or_else(|| Arc::new(Zone::fixed(0))), offset })
    }

    /// The smallest periods that give no more buckets than asked for.
    pub fn auto_date_histogram(&self) -> Res<Value> {
        self.check(&["field", "buckets", "minimum_interval", "format", "missing", "time_zone", "value_type", "script"])?;
        const STEPS: [(Unit, i64, &str, &[usize]); 6] = [(Unit::Second, 1000, "s", &[1, 5, 10, 30]), (Unit::Minute, 60_000, "m", &[1, 5, 10, 30]), (Unit::Hour, 3_600_000, "h", &[1, 3, 12]), (Unit::Day, 86_400_000, "d", &[1, 7]), (Unit::Month, 2_629_746_000, "M", &[1, 3]), (Unit::Year, 31_556_952_000, "y", &[1, 5, 10, 20, 50, 100])];
        let target = self.whole_number("buckets", 1)?.unwrap_or(10);
        if target > most_buckets() / 100 { return Err(EsError::bad(format!("buckets must be less than {}", most_buckets() / 100))) }
        let least = match self.body.get("minimum_interval") { None | Some(Value::Null) => 0, Some(m) => STEPS.iter().position(|s| m.as_str() == Some(unit_name(s.0))).ok_or_else(|| EsError::parse("minimum_interval must be one of [year, month, day, hour, minute, second]"))? };
        let w = self.number_fields(self.body)?;
        let shown = self.shown(&w, Lead::FirstMapped)?;
        let zone = self.zone(self.body)?.unwrap_or_else(|| Arc::new(Zone::fixed(0)));
        let of = |i: usize| Periods { step: Step::Unit(STEPS[i].0), zone: zone.clone(), offset: 0 };
        let most = |i: usize| target * STEPS[i].3.last().expect("there are some");
        // The different seconds there are, which is what the rest is made of.
        let mut starts: Vec<i64> = vec![];
        for (col, docs) in self.columns(&w)?.iter().zip(self.docs) { col.each_f64(docs, |_, v| starts.push(v as i64)); }
        let mut i = least;
        let floors = |i: usize, starts: &mut Vec<i64>| { let p = of(i); for s in starts.iter_mut() { *s = p.floor(*s) } starts.sort_unstable(); starts.dedup() };
        floors(i, &mut starts);
        let (Some(low), Some(high)) = (starts.first().copied(), starts.last().copied()) else { return Ok(json!({"buckets": [], "interval": format!("1{}", STEPS[least].2)})) };
        while i < 5 && (starts.len() > most(i) || high - low > most(i) as i64 * STEPS[i].1) { i += 1; floors(i, &mut starts) }
        // With the empty ones between them, there can be more.
        let all = |i: usize| -> Vec<i64> { let p = of(i); let (mut at, end) = (p.floor(low), p.floor(high)); let mut out = vec![at]; while at < end && out.len() <= most(i) + 1 { match p.next(at) { Some(n) => { at = n; out.push(n) } None => break } } out };
        let mut keys = all(i);
        while i < 5 && keys.len() > most(i) { i += 1; keys = all(i) }
        if i == 5 { let p = of(5); let end = p.floor(high); while keys.last().is_some_and(|k| *k < end) { match p.next(keys[keys.len() - 1]) { Some(n) => keys.push(n), None => break } } }
        let by = STEPS[i].3.iter().copied().find(|n| keys.len().div_ceil(*n) <= target).unwrap_or(1);
        let keys: Vec<i64> = keys.into_iter().step_by(by).collect();
        let mut groups = self.grouped(&w, &|v| { let v = v as i64; let p = of(i).floor(v); keys[keys.partition_point(|k| *k <= p).max(1) - 1] }, &|_| true, None)?;
        let mut buckets = vec![];
        for k in &keys { let of = groups.remove(k); self.gap.set(of.is_none()); buckets.push((String::new(), self.bucket_of(self.date_head(&shown, *k), &of.unwrap_or_else(|| nothing_like(self.docs)))?)) }
        let mut out = self.list(json!({}), buckets, false)?;
        out["interval"] = json!(format!("{by}{}", STEPS[i].2));
        Ok(out)
    }
}
