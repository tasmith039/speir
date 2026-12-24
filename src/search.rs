//! `_search`: run a query once, keeping the best hits by score or by fields, and the matches for aggregations.
use crate::aggs;
use crate::columns::Words;
use crate::dates::{self, Format};
use crate::docs::Docs;
use crate::error::{EsError, Res};
use crate::fields::{About, Fetch, single};
use crate::highlight::{Highlight, Ready};
use crate::index::{Found, Index, needs_routing, words};
use crate::mapping::{self, FieldDef, Kind, Mapping, Precision, Type, signed, unsigned};
use crate::marks::Mark;
use crate::nested::{Objects, Test};
use crate::query::{Ctx, Q};
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::sync::Arc;
use tantivy::collector::{Collector, SegmentCollector};
use tantivy::columnar::Column;
use tantivy::query::{BooleanQuery, ConstScoreQuery, EnableScoring, Explanation, Occur, Query, Scorer, Weight};
use tantivy::{DocAddress, DocId, DocSet, Score, Searcher, SegmentOrdinal, SegmentReader, TERMINATED};

mod inner;
pub use inner::Inner;

pub const MAX_WINDOW: usize = 10_000;

/// Matching records per segment, in order.
pub type Matches = Vec<Docs>;

#[derive(Clone, Debug)]
struct SortField { by: By, desc: bool, missing: Miss, pick: Pick, out: Out }
impl SortField { fn order(by: By) -> Self { SortField { by, desc: false, missing: Miss::Last, pick: Pick::Min, out: Out::Raw } } }
#[derive(Clone, Debug)]
enum By {
    Score, Doc, Number(String), Text(Arc<FieldDef>, String), Nothing,
    /// Where a record is stored. Only means something while nothing changes, as in a scroll.
    Place,
    /// A field of the objects being sorted, and the slot that says which object each value is of.
    Within(Box<By>, String),
}
/// Where a record without a value goes. For numbers that's always a number, such as the largest one there is.
#[derive(Clone, Debug)]
enum Miss { First, Last, Number(u64), Word(String) }
/// Which of a record's values counts, or what is made of them.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick { Min, Max, Sum, Avg, Median }
#[derive(Clone, Debug, PartialEq)]
enum Out { Score, Raw, Int, Unsigned, Float, Single, Text, Date { formats: Vec<Format>, nanos: bool, shown: bool } }

/// A sort value that can be compared between segments. `rank` puts records with no value first or last.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key { rank: u8, value: KeyValue }
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum KeyValue { None, Number(u64), Text(String) }

fn i64_key(v: i64) -> u64 { (v as u64) ^ (1 << 63) }
fn key_i64(k: u64) -> i64 { (k ^ (1 << 63)) as i64 }
fn f64_key(v: f64) -> u64 { let b = v.to_bits(); if v.is_sign_negative() { !b } else { b ^ (1 << 63) } }
fn key_f64(k: u64) -> f64 { f64::from_bits(if k >> 63 == 1 { k ^ (1 << 63) } else { !k }) }
/// Rounds halves up, as Java does.
fn round(v: f64) -> i64 { (v + 0.5).floor() as i64 }

/// How a type's values come out, and its smallest and largest number.
fn numbers(ty: &Type) -> (Out, u64, u64) {
    let ints = |out| (out, i64_key(i64::MIN), i64_key(i64::MAX));
    let floats = |out| (out, f64_key(f64::NEG_INFINITY), f64_key(f64::INFINITY));
    match ty {
        Type::Float(Precision::Single | Precision::Half) => floats(Out::Single),
        Type::Float(_) => floats(Out::Float),
        Type::Unsigned => ints(Out::Unsigned),
        Type::Int { name: "long", .. } => ints(Out::Int),
        Type::Int { .. } => (Out::Int, i64_key(i32::MIN as i64), i64_key(i32::MAX as i64)),
        Type::Date(f) => ints(Out::Date { formats: f.clone(), nanos: false, shown: false }),
        Type::DateNanos(f) => (Out::Date { formats: f.clone(), nanos: true, shown: false }, i64_key(0), i64_key(i64::MAX)),
        _ => ints(Out::Int),
    }
}

/// `within`: the nested field whose objects are being sorted, if it isn't records.
fn parse_sort(v: Option<&Value>, m: &Mapping, within: Option<&str>) -> Res<Vec<SortField>> {
    let mut out = sort_fields(v, m, within)?;
    // Sorting by score alone is the default order.
    if let [SortField { by: By::Score, desc: true, .. }] = out.as_slice() { out.clear() }
    Ok(out)
}
fn sort_fields(v: Option<&Value>, m: &Mapping, within: Option<&str>) -> Res<Vec<SortField>> {
    let list: Vec<&Value> = match v { None | Some(Value::Null) => return Ok(vec![]), Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    let mut out = vec![];
    for item in list {
        let (name, opts) = match item {
            Value::String(s) => (s.as_str(), json!({})),
            Value::Object(o) if o.len() == 1 => { let (k, v) = o.iter().next().unwrap(); (k.as_str(), match v { Value::String(s) => json!({"order": s}), Value::Object(_) => v.clone(), _ => return Err(EsError::parse(format!("malformed [sort] on [{k}]"))) }) }
            _ => return Err(EsError::parse("malformed [sort]: use \"field\", {\"field\": \"asc\"} or {\"field\": {\"order\": …}}")),
        };
        for k in opts.as_object().unwrap().keys() { if !["order", "missing", "unmapped_type", "mode", "format"].contains(&k.as_str()) { return Err(EsError::unsupported(format!("[{k}] in [sort]"))) } }
        let desc = match opts["order"].as_str().map(str::to_lowercase).as_deref() { None => name == "_score", Some("asc") => false, Some("desc") => true, Some(o) => return Err(EsError::parse(format!("unknown sort order [{o}]"))) };
        let pick = match opts.get("mode").map(|m| m.as_str().unwrap_or_default().to_lowercase()).as_deref() { None => if desc { Pick::Max } else { Pick::Min }, Some("min") => Pick::Min, Some("max") => Pick::Max, Some("sum") => Pick::Sum, Some("avg") => Pick::Avg, Some("median") => Pick::Median, Some(o) => return Err(EsError::bad(format!("Unknown SortMode [{o}]"))) };
        if let "_score" | "_doc" | "_shard_doc" = name {
            if let Some(k) = opts.as_object().unwrap().keys().find(|k| *k != "order") { return Err(EsError::parse(format!("[{k}] in [sort] on [{name}]"))) }
            out.push(if name == "_score" { SortField { by: By::Score, desc, missing: Miss::Last, pick, out: Out::Score } } else { SortField { desc, ..SortField::order(By::Doc) } });
            continue;
        }
        if name == mapping::ID { return Err(EsError::bad("Fielddata access on the _id field is disallowed")) }
        let field = if name == mapping::SEQ { None } else { m.field(name) };
        let (by, ty) = match &field {
            _ if name == mapping::SEQ => (By::Number(mapping::SEQ.into()), None),
            Some(f) => {
                let slot = (if within.is_some() { f.values() } else { f.column() })?.to_string();
                let by = if f.kind() == Kind::Keyword { By::Text(f.clone(), slot) } else { By::Number(slot) };
                (match m.objects_slot(f) { Some(o) if within.is_some() && f.nested.as_deref() == within => By::Within(by.into(), o.into()), _ if within.is_some() => By::Nothing, _ => by }, Some(f.ty.clone()))
            }
            None => match opts["unmapped_type"].as_str() {
                Some(t) => { let mut def = json!({"type": t}); if t == "scaled_float" { def["scaling_factor"] = json!(1) } let made = Mapping::create(Some(&json!({"properties": {"x": def}})), None)?; let f = made.own("x").expect("just made"); f.column()?; (By::Nothing, Some(f.ty.clone())) }
                None => return Err(EsError::new(400, "query_shard_exception", format!("No mapping found for [{name}] in order to sort on"))),
            },
        };
        let first = match opts.get("missing") { None => Some(false), Some(v) if v == "_last" => Some(false), Some(v) if v == "_first" => Some(true), Some(_) => None };
        let text = |ty: &Type| matches!(ty, Type::Keyword { .. } | Type::Flattened { .. });
        let mut field = match &ty {
            None => SortField { by, desc, missing: Miss::Last, pick, out: Out::Raw },
            Some(t) if text(t) => {
                if ![Pick::Min, Pick::Max].contains(&pick) { return Err(EsError::bad(format!("we only support MIN, MAX as sort modes on keywords, such as [{name}]"))) }
                SortField { by, desc, pick, out: Out::Text, missing: match first { Some(true) => Miss::First, Some(false) => Miss::Last, None => Miss::Word(mapping::plain_text(&opts["missing"]).ok_or_else(|| EsError::parse("bad [missing] in [sort]"))?) } }
            }
            Some(t) => {
                let (out, min, max) = numbers(t);
                if *t == Type::Unsigned && ![Pick::Min, Pick::Max].contains(&pick) { return Err(EsError::unsupported(format!("sorting by the sum, average or median of [{name}], an unsigned_long"))) }
                let missing = Miss::Number(match first { Some(first) => if first == desc { max } else { min }, None => after_number(&opts["missing"], &out, false).ok_or_else(|| EsError::bad(format!("For input string: {}, as the [missing] value of [{name}]", opts["missing"])))? });
                SortField { by, desc, missing, pick, out }
            }
        };
        if let Some(f) = opts.get("format").filter(|f| !f.is_null()) {
            let Out::Date { formats, shown, .. } = &mut field.out else { return Err(EsError::unsupported(format!("[format] in [sort] on [{name}], which isn't a date"))) };
            (*formats, *shown) = (dates::parse_formats(f.as_str())?, true);
        }
        out.push(field);
    }
    Ok(out)
}

/// Whether a sort has [_shard_doc] in it, which stands for where a record is stored.
fn names_shard_doc(v: Option<&Value>) -> bool {
    let is = |v: &Value| v == "_shard_doc" || v.get("_shard_doc").is_some();
    v.is_some_and(|v| v.as_array().map_or_else(|| is(v), |a| a.iter().any(is)))
}

/// A number from a request as a sort key. Those that are too large become the largest: JavaScript can't write that one.
fn after_number(v: &Value, out: &Out, dates_too: bool) -> Option<u64> {
    let int = |v: &Value| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str()?.parse().ok());
    Some(match out {
        Out::Score => u64::from((v.as_f64()? as f32).to_bits()),
        Out::Raw | Out::Text => v.as_u64()?,
        Out::Int => i64_key(int(v)?),
        Out::Unsigned => i64_key(unsigned(v.as_u64().or_else(|| v.as_f64().map(|f| f as u64)).or_else(|| v.as_str()?.parse().ok())?)),
        Out::Float => f64_key(match v.as_str() { Some("Infinity") => f64::INFINITY, Some("-Infinity") => f64::NEG_INFINITY, Some(s) => s.parse().ok()?, None => v.as_f64()? }),
        Out::Single => f64_key(key_f64(after_number(v, &Out::Float, false)?) as f32 as f64),
        Out::Date { formats, nanos, .. } => match v { Value::String(s) if dates_too => { let m = dates::parse(s, formats)?; i64_key(if *nanos { m.epoch_nanos()? } else { m.ms }) } v => i64_key(int(v)?) },
    })
}
fn parse_after(v: &Value, sort: &[SortField]) -> Res<Vec<Key>> {
    let vals = v.as_array().ok_or_else(|| EsError::parse("[search_after] must be an array"))?;
    if sort.is_empty() { return Err(EsError::bad("Sort must contain at least one field.")) }
    if vals.len() != sort.len() { return Err(EsError::bad(format!("search_after has {} value(s) but sort has {}.", vals.len(), sort.len()))) }
    vals.iter().zip(sort).enumerate().map(|(i, (v, s))| {
        let bad = || EsError::bad(if let Out::Date { .. } = s.out { format!("failed to parse date field [{v}] in [search_after]") } else { format!("Failed to parse search_after value for field {}: {v}", i + 1) });
        if v.is_null() { return Ok(match s.missing { Miss::Number(n) => Key { rank: 1, value: KeyValue::Number(n) }, Miss::First => Key { rank: 0, value: KeyValue::None }, _ => Key { rank: 2, value: KeyValue::None } }) }
        Ok(Key { rank: 1, value: if s.out == Out::Text { KeyValue::Text(mapping::plain_text(v).ok_or_else(bad)?) } else { KeyValue::Number(after_number(v, &s.out, true).ok_or_else(bad)?) } })
    }).collect()
}

struct Collect { sort: Vec<SortField>, limit: usize, after: Option<Vec<Key>>, keep_all: bool, need_score: bool, min_score: Option<f32>, group: Option<By> }

enum Source { Score, Number(Column<u64>), Text(Words, u64), Place, Nothing }
struct SegCollect {
    sources: Vec<(Source, SortField)>,
    after: Option<Vec<u128>>,
    limit: usize,
    heap: BinaryHeap<(Vec<u128>, DocId, u32)>,
    scratch: Vec<u128>,
    total: u64,
    matches: Option<Docs>,
    min_score: Option<f32>,
    max_score: f32,
    segment: SegmentOrdinal,
    seq: Column<u64>,
    groups: Option<Groups>,
}
/// `collapse`: the best record for each value of a field, for as many values as there are hits to show.
struct Groups { source: Source, best: BTreeMap<Vec<u128>, (DocId, u32, Option<u64>)>, places: HashMap<Option<u64>, Vec<u128>>, many: Option<DocId> }
struct Hit { keys: Vec<Key>, addr: DocAddress, score: f32, seq: u64, group: Option<KeyValue> }
struct SegFruit { hits: Vec<Hit>, total: u64, matches: Option<Docs>, max_score: f32, segment: SegmentOrdinal, many: Option<DocId> }

fn place_of(at: DocAddress) -> u64 { u64::from(at.segment_ord) << 32 | u64::from(at.doc_id) }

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
                Source::Place => Some(place_of(DocAddress::new(self.segment, doc))),
                Source::Number(c) => pick(c, doc, s),
                Source::Text(c, _) => if s.pick == Pick::Max { c.of(doc).max() } else { c.of(doc).min() }.map(|o| o * 2 + 1),
                Source::Nothing => None,
            };
            self.scratch.push(match (v, &s.missing, src) { (Some(v), ..) => code(1, v, s.desc), (_, Miss::Number(v), _) | (_, Miss::Word(_), Source::Text(_, v)) => code(1, *v, s.desc), (_, Miss::First, _) => code(0, 0, false), (_, Miss::Word(_), _) => code(1, 0, false), _ => code(2, 0, false) });
        }
        if self.after.as_ref().is_some_and(|a| self.scratch <= *a) { return }
        if let Some(g) = &mut self.groups {
            let mut values: Box<dyn Iterator<Item = u64>> = match &g.source { Source::Number(c) => Box::new(c.values_for_doc(doc)), Source::Text(c, _) => Box::new(c.of(doc)), _ => Box::new(std::iter::empty()) };
            let value = values.next();
            if values.next().is_some() { g.many.get_or_insert(doc); }
            drop(values);
            self.scratch.push(self.seq.first(doc).unwrap_or(0) as u128);
            match g.places.get(&value) {
                Some(place) => { if self.scratch >= *place { return } g.best.remove(place); }
                None if g.best.len() == self.limit => {
                    let (last, (_, _, of)) = g.best.last_key_value().expect("the limit isn't 0");
                    if self.scratch >= *last { return }
                    g.places.remove(of);
                    g.best.pop_last();
                }
                None => {}
            }
            g.places.insert(value, self.scratch.clone());
            g.best.insert(self.scratch.clone(), (doc, score.to_bits(), value));
            return
        }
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
fn pick(c: &Column<u64>, doc: DocId, s: &SortField) -> Option<u64> {
    if !c.get_cardinality().is_multivalue() { return c.first(doc) }
    let v = c.values_for_doc(doc);
    if s.pick == Pick::Min { return v.min() }
    if s.pick == Pick::Max { return v.max() }
    choose(v.collect(), s)
}
/// The one of these values that counts, or what is made of them.
fn choose(mut v: Vec<u64>, s: &SortField) -> Option<u64> {
    if v.len() < 2 { return v.pop() }
    if s.pick == Pick::Min { return v.into_iter().min() }
    if s.pick == Pick::Max { return v.into_iter().max() }
    v.sort_unstable();
    let (n, middle) = (v.len() as f64, &v[(v.len() - 1) / 2..=v.len() / 2]);
    Some(if let Out::Float | Out::Single = s.out {
        let sum = |v: &[u64]| v.iter().map(|k| key_f64(*k)).sum::<f64>();
        let x = match s.pick { Pick::Sum => sum(&v), Pick::Avg => sum(&v) / n, _ => sum(middle) / middle.len() as f64 };
        f64_key(if s.out == Out::Single { x as f32 as f64 } else { x })
    } else {
        let sum = |v: &[u64]| v.iter().fold(0i64, |a, k| a.wrapping_add(key_i64(*k)));
        i64_key(match s.pick { Pick::Sum => sum(&v), Pick::Avg => round(sum(&v) as f64 / n), _ => if middle.len() == 1 { key_i64(middle[0]) } else { round(sum(middle) as f64 / 2.0) } })
    })
}

impl SegmentCollector for SegCollect {
    type Fruit = tantivy::Result<SegFruit>;
    fn collect(&mut self, doc: DocId, score: Score) { self.add(doc, score) }
    fn harvest(self) -> Self::Fruit {
        let (sources, segment) = (self.sources, self.segment);
        let mut hits = vec![];
        let (best, group, many) = match self.groups { None => (self.heap.into_sorted_vec().into_iter().map(|(k, d, s)| (k, d, s, None)).collect::<Vec<_>>(), None, None), Some(g) => (g.best.into_iter().map(|(k, (d, s, v))| (k, d, s, v)).collect(), Some(g.source), g.many) };
        for (keys, doc, score, of) in best {
            let group = match (&group, of) { (None, _) => None, (Some(Source::Text(c, _)), Some(o)) => Some(KeyValue::Text(c.text(o)?)), (_, Some(n)) => Some(KeyValue::Number(n)), _ => Some(KeyValue::None) };
            let mut out = vec![];
            for (k, (src, s)) in keys.iter().zip(&sources) {
                let rank = (k >> 64) as u8;
                let raw = if s.desc { !(*k as u64) } else { *k as u64 };
                let value = match src { _ if rank != 1 => KeyValue::None, Source::Text(c, _) => KeyValue::Text(match &s.missing { Miss::Word(w) if raw % 2 == 0 => w.clone(), _ => c.text(raw / 2)? }), _ if matches!(s.missing, Miss::Word(_)) => match &s.missing { Miss::Word(w) => KeyValue::Text(w.clone()), _ => KeyValue::None }, _ => KeyValue::Number(raw) };
                out.push(Key { rank, value });
            }
            hits.push(Hit { keys: out, addr: DocAddress::new(segment, doc), score: f32::from_bits(score), seq: *keys.last().unwrap() as u64, group });
        }
        Ok(SegFruit { hits, total: self.total, matches: self.matches, max_score: self.max_score, segment, many })
    }
}

impl Collector for Collect {
    type Fruit = Vec<SegFruit>;
    type Child = SegCollect;
    fn requires_scoring(&self) -> bool { self.need_score }
    fn for_segment(&self, ord: SegmentOrdinal, reader: &SegmentReader) -> tantivy::Result<SegCollect> {
        let ff = reader.fast_fields();
        let seq = ff.u64(mapping::SEQ)?;
        let open = |by: &By, missing: &Miss| -> tantivy::Result<Source> {
            Ok(match by {
                By::Score => Source::Score,
                By::Doc => Source::Number(seq.clone()),
                By::Place => Source::Place,
                By::Nothing | By::Within(..) => Source::Nothing,
                By::Number(slot) => ff.u64_lenient(slot)?.map_or(Source::Nothing, |(c, _)| Source::Number(c)),
                By::Text(f, slot) => match Words::open(reader, f, slot)? { None => Source::Nothing, Some(w) => { let missing = if let Miss::Word(m) = missing { place(&w, f, m)? } else { 0 }; Source::Text(w, missing) } },
            })
        };
        let sources = self.sort.iter().map(|s| Ok((open(&s.by, &s.missing)?, s.clone()))).collect::<tantivy::Result<Vec<_>>>()?;
        let groups = self.group.as_ref().map(|by| tantivy::Result::Ok(Groups { source: open(by, &Miss::Last)?, best: BTreeMap::new(), places: HashMap::new(), many: None })).transpose()?;
        // Where the previous page ended, in this segment's terms. A word this segment lacks falls between two ordinals.
        let after = self.after.as_ref().map(|keys| keys.iter().zip(&sources).map(|(k, (src, s))| Ok(match (&k.value, src) {
            (KeyValue::None, _) => code(k.rank, 0, false),
            (KeyValue::Number(n), _) => code(1, *n, s.desc),
            (KeyValue::Text(t), Source::Text(c, _)) => code(1, match &s.by { By::Text(f, _) => place(c, f, t)?, _ => 0 }, s.desc),
            // Every record here has the [missing] word, if there is one: it comes before or after them all.
            (KeyValue::Text(t), _) => match &s.missing { Miss::Word(w) if (t < w) != s.desc && t != w => code(0, 0, false), Miss::Word(_) => code(1, 0, false), _ => code(1, 0, false) },
        })).collect::<tantivy::Result<Vec<_>>>()).transpose()?;
        Ok(SegCollect { sources, after, limit: self.limit, heap: BinaryHeap::new(), scratch: vec![], total: 0, matches: self.keep_all.then(|| Docs::new(reader.max_doc())), min_score: self.min_score, max_score: 0.0, segment: ord, seq, groups })
    }
    fn merge_fruits(&self, fruits: Vec<tantivy::Result<SegFruit>>) -> tantivy::Result<Self::Fruit> { fruits.into_iter().collect() }
}
/// A word this segment lacks falls between two numbers.
fn place(c: &Words, f: &FieldDef, word: &str) -> tantivy::Result<u64> { Ok(match c.find(f, word)? { Ok(o) => o * 2 + 1, Err(o) => o * 2 }) }

fn compare(a: &Hit, b: &Hit, sort: &[SortField]) -> Ordering {
    if sort.is_empty() { return b.score.total_cmp(&a.score).then(a.seq.cmp(&b.seq)) }
    for ((x, y), s) in a.keys.iter().zip(&b.keys).zip(sort) {
        let o = x.rank.cmp(&y.rank).then_with(|| if s.desc { y.value.cmp(&x.value) } else { x.value.cmp(&y.value) });
        if o != Ordering::Equal { return o }
    }
    a.seq.cmp(&b.seq)
}

fn sort_json(k: &Key, s: &SortField) -> Value {
    let n = match &k.value { KeyValue::None => return Value::Null, KeyValue::Text(t) => return json!(t), KeyValue::Number(n) => *n };
    let float = |v: Value, f: f64| if f.is_finite() { v } else { json!(if f > 0.0 { "Infinity" } else { "-Infinity" }) };
    match &s.out {
        Out::Score => single(f32::from_bits(n as u32)),
        Out::Raw | Out::Text => json!(n),
        Out::Int => json!(key_i64(n)),
        Out::Unsigned => json!(signed(key_i64(n))),
        Out::Float => float(json!(key_f64(n)), key_f64(n)),
        Out::Single => float(single(key_f64(n) as f32), key_f64(n)),
        Out::Date { shown: true, .. } if matches!(s.missing, Miss::Number(m) if m == n) => Value::Null,
        Out::Date { formats, nanos: true, shown: true } => { let v = key_i64(n); json!(dates::show(v.div_euclid(1_000_000), v.rem_euclid(1_000_000) as u32, formats)) }
        Out::Date { formats, shown: true, .. } => json!(dates::show(key_i64(n), 0, formats)),
        Out::Date { .. } => json!(key_i64(n)),
    }
}

/// The score of a query for each of these records, or `None` for those it doesn't match.
pub fn scores(searcher: &Searcher, q: &dyn Query, at: &[DocAddress], scored: bool) -> Res<Vec<Option<f32>>> {
    let weight = q.weight(if scored { EnableScoring::enabled_from_searcher(searcher) } else { EnableScoring::disabled_from_searcher(searcher) })?;
    let mut order: Vec<usize> = (0..at.len()).collect();
    order.sort_by_key(|i| at[*i]);
    let (mut out, mut segment, mut scorer) = (vec![None; at.len()], None, None);
    for i in order {
        let DocAddress { segment_ord, doc_id } = at[i];
        if segment != Some(segment_ord) { (segment, scorer) = (Some(segment_ord), Some(weight.scorer(searcher.segment_reader(segment_ord), 1.0)?)) }
        let s = scorer.as_mut().expect("opened above");
        let doc = if s.doc() < doc_id { s.seek(doc_id) } else { s.doc() };
        if doc == doc_id { out[i] = Some(s.score()) }
    }
    Ok(out)
}

/// What to say about each hit.
struct Show { source: SourceFilter, fetch: Fetch, version: bool, seq: bool, highlight: Option<Highlight> }
impl Show {
    const KEYS: [&'static str; 4] = ["_source", "version", "seq_no_primary_term", "highlight"];
    /// `found` is what the query looks for.
    fn parse(o: &Map<String, Value>, ctx: &Ctx, found: Vec<Mark>) -> Res<Self> {
        let m = ctx.mapping;
        let fetch = Fetch::parse(o)?;
        fetch.check(m, None)?;
        let source = SourceFilter::of(o, &fetch)?;
        if fetch.nothing() && o.get("_source").is_some_and(|s| s != false) { return Err(EsError::bad("[stored_fields] cannot be disabled if [_source] is requested")) }
        Ok(Show { source, fetch, version: o.get("version").is_some_and(|v| v == true), seq: o.get("seq_no_primary_term").is_some_and(|v| v == true), highlight: o.get("highlight").filter(|h| !h.is_null()).map(|h| Highlight::parse(h, ctx, found)).transpose()? })
    }
    fn hits(&self, index: &Index, m: &Mapping, searcher: &Searcher, at: &[DocAddress]) -> Res<Vec<Value>> {
        let found = self.highlight.as_ref().map(|h| h.on(searcher, at)).transpose()?;
        at.iter().enumerate().map(|(i, a)| self.hit(index, m, searcher, *a, found.as_ref().map(|f| (f, i)))).collect()
    }
    fn hit(&self, index: &Index, m: &Mapping, searcher: &Searcher, at: DocAddress, found: Option<(&Ready, usize)>) -> Res<Value> {
        let (id, source) = index.source(searcher, at)?;
        let ff = searcher.segment_reader(at.segment_ord).fast_fields();
        let number = |c: &str| -> Res<u64> { Ok(ff.u64(c)?.first(at.doc_id).unwrap_or(0)) };
        let (routing, ignored) = (words(searcher, mapping::ROUTING, at)?.pop(), words(searcher, mapping::IGNORED, at)?);
        let mut hit = json!({"_index": index.name});
        if !self.fetch.nothing() {
            hit["_id"] = json!(id);
            if let Some(r) = &routing { hit["_routing"] = json!(r) }
            if !ignored.is_empty() { hit["_ignored"] = json!(ignored) }
        }
        let (version, seq) = (number(mapping::VERSION)?, number(mapping::SEQ)?);
        if self.version { hit["_version"] = json!(version) }
        if self.seq { hit["_seq_no"] = json!(seq); hit["_primary_term"] = json!(1) }
        self.fetch.add(m, &About { index: &index.name, id: &id, version, seq, routing: routing.as_deref(), ignored: &ignored }, &source, None, &mut hit)?;
        if let Some((f, i)) = found && let Some(h) = f.of(i, m, &index.name, &source)? { hit["highlight"] = h }
        if let Some(s) = self.source.apply(source) { hit["_source"] = s }
        Ok(hit)
    }
}

/// `_source` filtering: which fields to return with each hit.
pub struct SourceFilter { pub off: bool, include: Vec<String>, exclude: Vec<String> }
impl SourceFilter {
    /// What a request asks for, with what [stored_fields] says about it.
    fn of(o: &Map<String, Value>, fetch: &Fetch) -> Res<Self> {
        let f = Self::parse(o.get("_source"))?;
        Ok(SourceFilter { off: if fetch.wants_source() { false } else { f.off || o.get("_source").is_none() && fetch.hides_source() }, ..f })
    }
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
    let c = Collect { sort: vec![], limit: 0, after: None, keep_all: true, need_score: false, min_score: None, group: None };
    by_segment(searcher, &mut searcher.search(q, &c)?)
}
fn by_segment(searcher: &Searcher, fruits: &mut [SegFruit]) -> Res<Matches> {
    let mut out: Matches = searcher.segment_readers().iter().map(|r| Docs::new(r.max_doc())).collect();
    for f in fruits { if let Some(m) = f.matches.take() { out[f.segment as usize] = m } }
    Ok(out)
}

const KEYS: [&str; 21] = ["suggest", "collapse", "rescore", "query", "from", "size", "sort", "aggs", "aggregations", "track_total_hits", "search_after", "post_filter", "min_score", "track_scores", "timeout", "explain", "profile", "include_named_queries_score", "stats", "terminate_after", "indices_boost"];

/// An index as it was at one moment, and what whoever asks may see of it.
#[derive(Clone)]
pub struct Frozen { pub index: Arc<Index>, mapping: Arc<Mapping>, searcher: Searcher, only: Option<Value> }
impl Frozen {
    pub fn new(index: Arc<Index>, only: Option<Value>) -> Res<Self> {
        index.check_open()?;
        // In this order: see `Index::core`.
        let mapping = index.mapping();
        Ok(Frozen { mapping, searcher: index.searcher(), index, only })
    }
    /// The next page. What only the first one has, such as aggregations, is for whoever asks to leave out.
    pub fn page(&self, body: &Value, page: &mut Page) -> Res<Value> { run(&self.index, &self.mapping, &self.searcher, body, self.only.as_ref(), page) }
}

/// How far a search got that goes on in another request.
#[derive(Clone, Debug, Default)]
pub struct Page {
    kind: Paging,
    /// Only the records whose number divided by the second leaves the first.
    slice: Option<(u64, u64)>,
    after: Option<Vec<Key>>,
    /// How many records there are, once that's known.
    pub total: Option<u64>,
}
impl Page { pub fn new(kind: Paging, slice: Option<(u64, u64)>, total: Option<u64>) -> Self { Page { kind, slice, after: None, total } } }
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Paging {
    /// Nothing is remembered.
    #[default] No,
    /// `Page` remembers where the page ended.
    Scroll,
    /// The request says where the page before ended.
    Moment,
}

/// Every so many records, for `slice`. A record is in one of the slices, and stays in it while the index is the same.
#[derive(Clone, Debug)]
struct Slice { id: u64, max: u64 }
impl Query for Slice { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> { Ok(Box::new(self.clone())) } }
impl Weight for Slice {
    fn scorer(&self, reader: &SegmentReader, _: Score) -> tantivy::Result<Box<dyn Scorer>> {
        let mut s = SliceScorer { of: self.clone(), seq: reader.fast_fields().u64(mapping::SEQ)?, doc: 0, max: reader.max_doc() };
        s.go(0);
        Ok(Box::new(s))
    }
    fn explain(&self, _: &SegmentReader, _: DocId) -> tantivy::Result<Explanation> { Ok(Explanation::new("slice", 1.0)) }
}
struct SliceScorer { of: Slice, seq: Column<u64>, doc: DocId, max: DocId }
impl SliceScorer { fn go(&mut self, from: DocId) -> DocId { self.doc = (from..self.max).find(|d| self.seq.first(*d).unwrap_or(0) % self.of.max == self.of.id).unwrap_or(TERMINATED); self.doc } }
impl DocSet for SliceScorer {
    fn advance(&mut self) -> DocId { if self.doc < TERMINATED { self.go(self.doc + 1) } else { TERMINATED } }
    fn seek(&mut self, target: DocId) -> DocId { if target > self.doc { self.go(target) } else { self.doc } }
    fn doc(&self) -> DocId { self.doc }
    fn size_hint(&self) -> u32 { self.max / self.of.max as u32 }
}
impl Scorer for SliceScorer { fn score(&mut self) -> Score { 1.0 } }

/// The next records in the order they're stored. Only looks at those, however many came before.
fn next_in_order(searcher: &Searcher, q: &dyn Query, after: Option<u64>, size: usize, keys: usize) -> Res<Vec<Hit>> {
    let weight = q.weight(EnableScoring::disabled_from_searcher(searcher))?;
    let (first, mut from) = after.map_or((0, 0), |p| ((p >> 32) as usize, (p as u32).saturating_add(1)));
    let mut out = vec![];
    for (ord, reader) in searcher.segment_readers().iter().enumerate().skip(first) {
        let mut scorer = weight.scorer(reader, 1.0)?;
        let mut doc = if scorer.doc() < from { if from >= reader.max_doc() { TERMINATED } else { scorer.seek(from) } } else { scorer.doc() };
        from = 0;
        while doc != TERMINATED {
            if out.len() == size { return Ok(out) }
            if !reader.is_deleted(doc) {
                let addr = DocAddress::new(ord as u32, doc);
                out.push(Hit { keys: vec![Key { rank: 1, value: KeyValue::Number(place_of(addr)) }; keys], addr, score: 0.0, seq: 0, group: None });
            }
            doc = scorer.advance();
        }
    }
    Ok(out)
}

/// Both must match, and only the first one counts for the score.
fn within(q: Box<dyn Query>, filter: Box<dyn Query>) -> Box<dyn Query> {
    Box::new(BooleanQuery::with_minimum_required_clauses(vec![(Occur::Must, q), (Occur::Must, Box::new(ConstScoreQuery::new(filter, 0.0)))], 0))
}

/// `only` is a query for the records that whoever asks may see. Nothing in the answer comes from any other.
pub fn search(index: &Index, body: &Value, only: Option<&Value>) -> Res<Value> {
    let started = std::time::Instant::now();
    index.check_open()?;
    let found = run(index, &index.mapping(), &index.searcher(), body, only, &mut Page::default())?;
    let mut result = json!({"took": started.elapsed().as_millis() as u64, "timed_out": false, "_shards": {"total": 1, "successful": 1, "skipped": 0, "failed": 0}});
    if let (Some(out), Value::Object(found)) = (result.as_object_mut(), found) { out.extend(found) }
    Ok(result)
}

/// The hits and the rest of what a search answers, all from the same moment.
fn run(index: &Index, mapping: &Mapping, searcher: &Searcher, body: &Value, only: Option<&Value>, page: &mut Page) -> Res<Value> {
    let o = body.as_object().ok_or_else(|| EsError::parse("the search body must be a JSON object"))?;
    if let Some(k) = o.keys().find(|k| ![&KEYS[..], &Show::KEYS, &Fetch::KEYS].iter().any(|l| l.contains(&k.as_str()))) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in a search"))) }
    if o.get("profile").is_some_and(|v| v != false) { return Err(EsError::unsupported("[profile]")) }
    if o.get("terminate_after").is_some_and(|v| v != 0) { return Err(EsError::unsupported("[terminate_after]")) }
    if o.get("indices_boost").is_some_and(|v| v != &json!([]) && v != &json!({})) { return Err(EsError::unsupported("[indices_boost]")) }
    let yes = |k: &str| o.get(k).is_some_and(|v| v == true);
    let number = |k: &str, d: usize| -> Res<usize> { o.get(k).map_or(Ok(d), |v| v.as_u64().or_else(|| v.as_str()?.parse().ok()).map(|n| n as usize).ok_or_else(|| EsError::bad(format!("[{k}] parameter must be a whole number that isn't negative, but was {v}")))) };
    let (from, size) = (number("from", 0)?, number("size", 10)?);
    if from.saturating_add(size) > MAX_WINDOW { return Err(EsError::bad(format!("Result window is too large, from + size must be less than or equal to: [{MAX_WINDOW}] but was [{}]. Use [search_after] to page further.", from.saturating_add(size)))) }

    let ctx = Ctx::new(index, mapping, searcher, only);
    let given = |k: &str| o.get(k).is_some_and(|v| !v.is_null());
    if given("suggest") && only.is_some() { return Err(EsError::bad("[suggest] would show words from records that this API key can't see")) }
    let mut sort = if page.kind == Paging::Moment { sort_fields(o.get("sort"), mapping, None)? } else { parse_sort(o.get("sort"), mapping, None)? };
    let by_score = sort.is_empty();
    let show_score = by_score || yes("track_scores") || sort.iter().any(|s| matches!(s.by, By::Score));
    let name_scores = yes("include_named_queries_score");
    ctx.unscored.set(!show_score && !o.contains_key("min_score") && !name_scores);
    ctx.all_scores.set(name_scores);
    // Suggestions alone don't search for anything.
    let only_suggest = given("suggest") && !given("query") && !given("aggs") && !given("aggregations");
    let asked = o.get("query").filter(|q| !q.is_null()).cloned().unwrap_or(if only_suggest { json!({"match_none": {}}) } else { json!({"match_all": {}}) });
    if o.contains_key("highlight") { ctx.marks.replace(Some(vec![])); }
    ctx.inner.replace(Some(vec![]));
    let mut query = ctx.query(&asked)?;
    let found = ctx.marks.take().unwrap_or_default();
    let named = (ctx.names.borrow().len(), ctx.tests.borrow().len());
    ctx.unscored.set(!name_scores);
    let after = o.get("search_after").filter(|a| page.kind == Paging::No || !a.is_null());
    let mut after = if page.kind == Paging::Moment { None } else { after.map(|a| parse_after(a, &sort)).transpose()? };
    let collapse = o.get("collapse").filter(|c| !c.is_null()).map(|c| Collapse::parse(c, mapping)).transpose()?;
    if given("search_after") && let Some(c) = &collapse && !matches!(sort.as_slice(), [s] if matches!((&s.by, &c.by), (By::Number(a), By::Number(b)) | (By::Text(_, a), By::Text(_, b)) if a == b)) { return Err(EsError::bad("Cannot use [collapse] in conjunction with [search_after] unless the search is sorted on the same field. Multiple sort fields are not allowed.")) }
    let again = rescores(o.get("rescore"), &ctx)?;
    if !again.is_empty() && !by_score { return Err(EsError::bad("Cannot use [sort] option in conjunction with [rescore].")) }
    if !again.is_empty() && yes("explain") { return Err(EsError::unsupported("[explain] together with [rescore]")) }
    if given("search_after") && from > 0 { return Err(EsError::bad("`from` parameter must be set to 0 when `search_after` is used.")) }
    // What makes every record's place in the order its own. After the checks above: they are about what was asked.
    if page.kind != Paging::No { for s in &mut sort { if let By::Doc = s.by { s.by = By::Place } } }
    let mut shown_keys = sort.len();
    match page.kind {
        Paging::No => {}
        Paging::Scroll => {
            if by_score { sort.push(SortField { by: By::Score, desc: true, missing: Miss::Last, pick: Pick::Max, out: Out::Score }) }
            if !sort.iter().any(|s| matches!(s.by, By::Place)) { sort.push(SortField::order(By::Doc)) }
            after = page.after.take();
        }
        Paging::Moment => {
            let given = o.get("search_after").filter(|a| !a.is_null());
            // Without the number that's added here, it goes on after every record with the values that are given.
            if !by_score && !names_shard_doc(o.get("sort")) && given.and_then(Value::as_array).is_none_or(|a| a.len() == sort.len() + 1) { sort.push(SortField::order(By::Place)) }
            shown_keys = sort.len();
            after = given.map(|a| parse_after(a, &sort)).transpose()?;
        }
    }
    let agg_spec = o.get("aggs").or(o.get("aggregations"));
    let post = o.get("post_filter").filter(|f| !f.is_null()).map(|f| ctx.query(f)).transpose()?;
    let mut inner = ctx.inner.take().unwrap_or_default();
    if !inner.is_empty() && named != (ctx.names.borrow().len(), ctx.tests.borrow().len()) { return Err(EsError::unsupported("a [_name] in [post_filter] or [rescore] together with [inner_hits]")) }
    let names = Names::new(ctx.names.take(), ctx.tests.take(), name_scores);
    // Elasticsearch prepares them one after another, and each also has the names of the ones before it.
    crate::score::java_order(&mut inner, 16, |i| &i.name);
    let mut before = vec![];
    let inner: Vec<(Inner, Names)> = inner.into_iter().map(|i| { before.extend(i.names.iter().cloned()); (i, Names::new(vec![], before.clone(), name_scores)) }).collect();
    if let Some(only) = only { query = within(query, visible(index, mapping, searcher, only)?) }
    if let Some((id, max)) = page.slice { query = within(query, Box::new(Slice { id, max })) }
    let show = Show::parse(o, &ctx, found)?;
    if !inner.is_empty() && show.fetch.nothing() { return Err(EsError::unsupported("[stored_fields: _none_] together with [inner_hits]")) }
    let suggestions = o.get("suggest").filter(|s| !s.is_null()).map(|s| crate::suggest::run(&ctx, s, &|at| {
        if yes("explain") { return Err(EsError::unsupported("[explain] together with a [completion] suggester")) }
        if !by_score { return Err(EsError::bad("[sort] can't be used together with a [completion] suggester")) }
        if !inner.is_empty() { return Err(EsError::unsupported("[inner_hits] together with a [completion] suggester")) }
        let mut hits = show.hits(index, mapping, searcher, at)?;
        for (hit, matched) in hits.iter_mut().zip(names.of(searcher, at)?) { matched.show(hit) }
        Ok(hits)
    })).transpose()?;
    let min_score = o.get("min_score").map(|m| m.as_f64().map(|m| m as f32).ok_or_else(|| EsError::parse("[min_score] must be a number"))).transpose()?;
    let untracked = page.kind == Paging::Moment && o.get("track_total_hits") == Some(&json!(false));
    let place = |k: &Key| match k.value { KeyValue::Number(n) => n, _ => 0 };
    let in_order = page.kind != Paging::No && !by_score && sort.iter().all(|s| matches!(s.by, By::Place) && !s.desc) && after.as_ref().is_none_or(|a| a.iter().all(|k| place(k) == place(&a[0])))
        && !show_score && !name_scores && min_score.is_none() && agg_spec.is_none() && post.is_none() && collapse.is_none() && !given("suggest") && from == 0 && size > 0 && (page.total.is_some() || untracked);
    let window = again.iter().map(|r| r.window).max().unwrap_or(0);
    let mut collect = Collect { limit: if size == 0 { 0 } else { window.max(from + size) }, group: collapse.as_ref().map(|c| c.by.clone()), after, keep_all: agg_spec.is_some(), need_score: (show_score && size > 0) || min_score.is_some(), min_score, sort };

    let (mut aggregations, mut max_score, mut hits);
    (aggregations, max_score) = (None, 0.0);
    let total = if in_order {
        hits = next_in_order(searcher, &*query, collect.after.as_ref().map(|a| place(&a[0])), size, collect.sort.len())?;
        ctx.check_failed()?;
        page.total.unwrap_or(0)
    } else {
        let mut fruits = searcher.search(&*query, &collect)?;
        ctx.check_failed()?;
        if let Some(spec) = agg_spec {
            aggregations = Some(aggs::run(&ctx, spec, &by_segment(searcher, &mut fruits)?)?);
        }
        if let Some(post) = post {
            collect.keep_all = false;
            fruits = searcher.search(&*within(query, post), &collect)?;
        }
        ctx.check_failed()?;
        let total: u64 = fruits.iter().map(|f| f.total).sum();
        max_score = fruits.iter().map(|f| f.max_score).fold(0.0, f32::max);
        if let Some(doc) = fruits.iter().find_map(|f| f.many) { return Err(EsError::bad(format!("failed to extract doc:{doc}, the grouping field must be single valued"))) }
        hits = fruits.into_iter().flat_map(|f| f.hits).collect();
        hits.sort_by(|a, b| compare(a, b, &collect.sort));
        if collapse.is_some() { let mut seen = HashSet::new(); hits.retain(|h| seen.insert(h.group.clone())); hits.truncate(collect.limit) }
        if !again.is_empty() && !hits.is_empty() {
            hits.truncate(collect.limit);
            for r in &again { r.apply(searcher, &mut hits)? }
            max_score = hits[0].score;
        }
        total
    };
    page.after = hits.get((from + size).min(hits.len()).wrapping_sub(1)).map(|h| h.keys.clone()).or(collect.after.take());
    if !untracked { page.total = Some(total) }
    let hits: Vec<Hit> = hits.into_iter().skip(from).take(size).collect();

    let at: Vec<DocAddress> = hits.iter().map(|h| h.addr).collect();
    let matched = names.of(searcher, &at)?;
    let mut out = vec![];
    for ((h, matched), mut hit) in hits.iter().zip(matched).zip(show.hits(index, mapping, searcher, &at)?) {
        hit["_score"] = if show_score { single(h.score) } else { Value::Null };
        if !by_score { hit["sort"] = h.keys.iter().zip(&collect.sort).take(shown_keys).map(|(k, s)| sort_json(k, s)).collect() }
        matched.show(&mut hit);
        for (i, names) in &inner { hit["inner_hits"][&i.name] = i.hits(index, mapping, searcher, h.addr, names)? }
        if let (Some(c), Some(g)) = (&collapse, &h.group) {
            if *g != KeyValue::None { hit["fields"][&c.name] = json!([c.value(g)]); }
            for (name, inner) in &c.inner { hit["inner_hits"][name] = json!({"hits": run(index, mapping, searcher, &c.within(inner, g, &asked, o.get("post_filter"), name_scores), only, &mut Page::default())?["hits"]}); }
        }
        if yes("explain") { hit["_explanation"] = crate::explain::explain(&ctx, &asked, h.addr)?; }
        out.push(hit);
    }
    let mut result = json!({"hits": {"total": {"value": total, "relation": "eq"}, "max_score": if (by_score || yes("track_scores")) && size > 0 && total > 0 { single(max_score) } else { Value::Null }, "hits": out}});
    match o.get("track_total_hits") {
        None | Some(Value::Null | Value::Bool(true)) => {}
        Some(Value::Bool(false)) => { result["hits"].as_object_mut().unwrap().shift_remove("total"); }
        Some(n) => { let n = n.as_i64().filter(|n| *n >= -1).ok_or_else(|| EsError::bad(format!("[track_total_hits] parameter must be positive or equals to -1, got {n}")))?; if n >= 0 && total > n as u64 { result["hits"]["total"] = json!({"value": n, "relation": "gte"}) } }
    }
    if let Some(a) = aggregations { result["aggregations"] = a }
    if let Some(s) = suggestions.filter(|s| !s.is_empty()) { result["suggest"] = Value::Object(s) }
    Ok(result)
}

/// The queries with a [_name] that match a record, and what they score.
struct Matched { of: Map<String, Value>, scores: bool }
impl Matched { fn show(self, hit: &mut Value) { if !self.of.is_empty() { hit["matched_queries"] = if self.scores { json!(self.of) } else { self.of.keys().map(|k| json!(k)).collect() } } } }
/// A condition on nested objects that has a [_name], and which nested field it's about.
pub type Condition = (String, String, Test);
/// The queries with a [_name], and the conditions on nested objects that have one.
struct Names { all: Vec<(String, Named)>, scores: bool }
enum Named { Query(Q), Test(String, Test) }
impl Names {
    fn new(queries: Vec<(String, Q)>, tests: Vec<Condition>, scores: bool) -> Self {
        let mut all: Vec<_> = queries.into_iter().map(|(n, q)| (n, Named::Query(q))).chain(tests.into_iter().map(|(n, path, t)| (n, Named::Test(path, t)))).collect();
        // Of two by the same name, the last one counts.
        let mut seen = HashSet::new();
        all.reverse();
        all.retain(|(n, _)| seen.insert(n.clone()));
        all.reverse();
        crate::score::java_order(&mut all, 16, |(n, _)| n);
        Names { all, scores }
    }
    fn of(&self, searcher: &Searcher, at: &[DocAddress]) -> Res<Vec<Matched>> {
        let mut out: Vec<Matched> = at.iter().map(|_| Matched { of: Map::new(), scores: self.scores }).collect();
        for (name, n) in &self.all {
            let found = match n {
                Named::Query(q) => scores(searcher, &**q, at, self.scores)?,
                // To Elasticsearch, a record is one more object, without any of the fields: a [match_all] finds it too.
                Named::Test(_, t) => at.iter().map(|a| Ok(Objects::open(t, None, searcher.segment_reader(a.segment_ord))?.score(a.doc_id, -1))).collect::<Res<_>>()?,
            };
            for (m, s) in out.iter_mut().zip(found) { if let Some(s) = s { m.of.insert(name.clone(), single(s)); } }
        }
        Ok(out)
    }
    fn of_object(&self, reader: &SegmentReader, doc: DocId, path: &str, object: i64) -> Res<Matched> {
        let mut out = Matched { of: Map::new(), scores: self.scores };
        for (name, n) in &self.all { if let Named::Test(p, t) = n && let Some(s) = Objects::open(t, None, reader)?.score(doc, if p == path { object } else { -1 }) { out.of.insert(name.clone(), single(s)); } }
        Ok(out)
    }
}

/// `collapse`: one hit for each value of a field.
struct Collapse { name: String, by: By, out: Out, inner: Vec<(String, Map<String, Value>)> }
impl Collapse {
    fn parse(v: &Value, m: &Mapping) -> Res<Self> {
        let o = v.as_object().ok_or_else(|| EsError::parse("[collapse] must be an object"))?;
        if let Some(k) = o.keys().find(|k| !["field", "inner_hits", "max_concurrent_group_searches"].contains(&k.as_str())) { return Err(EsError::parse(format!("[collapse] unknown field [{k}]"))) }
        let name = o.get("field").and_then(Value::as_str).ok_or_else(|| EsError::bad("no collapse field specified"))?.to_string();
        let f = m.field(&name).ok_or_else(|| EsError::bad(format!("no mapping found for `{name}` in order to collapse on")))?;
        if !matches!(f.ty, Type::Keyword { wildcard: false, .. } | Type::Int { .. } | Type::Unsigned | Type::Float(_)) || f.key.is_some() { return Err(EsError::bad(format!("collapse is not supported for the field [{}] of the type [{}]", f.path, f.type_name()))) }
        if !f.doc_values { return Err(EsError::bad(format!("cannot collapse on field `{name}` without `doc_values`"))) }
        // The objects of a nested field aren't part of the record.
        let by = if f.nested.is_some() { By::Nothing } else { let slot = f.column()?.to_string(); if f.kind() == Kind::Keyword { By::Text(f.clone(), slot) } else { By::Number(slot) } };
        let list = match o.get("inner_hits") { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
        let mut inner: Vec<(String, Map<String, Value>)> = vec![];
        for i in list {
            let mut i = i.as_object().ok_or_else(|| EsError::parse("[inner_hits] must be an object"))?.clone();
            if let Some(k) = i.keys().find(|k| !["name", "ignore_unmapped", "from", "size", "explain", "track_scores", "sort", "collapse"].contains(&k.as_str()) && !Show::KEYS.contains(&k.as_str()) && !Fetch::KEYS.contains(&k.as_str())) { return Err(EsError::parse(format!("[inner_hits] unknown field [{k}]"))) }
            i.shift_remove("ignore_unmapped");
            if i.get("collapse").is_some_and(|c| c.get("inner_hits").is_some()) { return Err(EsError::parse("[inner_hits] in the [collapse] of [inner_hits] isn't allowed")) }
            let name = i.shift_remove("name").and_then(|n| n.as_str().map(str::to_string)).ok_or_else(|| EsError::parse("inner_hits must have a [name]; set the [name] field in the inner_hits definition"))?;
            i.entry("size").or_insert(json!(3));
            if !inner.iter().any(|(n, _)| *n == name) { inner.push((name, i)) }
        }
        if !inner.is_empty() && !f.indexed { return Err(EsError::bad(format!("cannot expand `inner_hits` for collapse field `{name}`, only indexed field can retrieve `inner_hits`"))) }
        Ok(Collapse { name, by, out: if f.kind() == Kind::Keyword { Out::Text } else { numbers(&f.ty).0 }, inner })
    }
    fn value(&self, v: &KeyValue) -> Value { let s = SortField { by: By::Nothing, desc: false, missing: Miss::Last, pick: Pick::Min, out: self.out.clone() }; sort_json(&Key { rank: 1, value: v.clone() }, &s) }
    /// The search for more hits like one of them.
    fn within(&self, inner: &Map<String, Value>, v: &KeyValue, query: &Value, post: Option<&Value>, name_scores: bool) -> Value {
        let mut b = json!({"must": [query]});
        if *v == KeyValue::None { b["must_not"] = json!([{"exists": {"field": self.name}}]); b["filter"] = json!([]) } else { b["filter"] = json!([{"term": {&self.name: self.value(v)}}]) }
        if let (Some(p), Some(f)) = (post.filter(|p| !p.is_null()), b["filter"].as_array_mut()) { f.push(p.clone()) }
        let mut o = inner.clone();
        o.insert("query".into(), json!({"bool": b}));
        o.insert("include_named_queries_score".into(), json!(name_scores));
        Value::Object(o)
    }
}

/// `rescore`: score the best hits again, with a query that would be too slow for all of them.
struct Rescore { window: usize, query: Q, first: f32, second: f32, mode: String }
fn rescores(v: Option<&Value>, ctx: &Ctx) -> Res<Vec<Rescore>> {
    let list: Vec<&Value> = match v { None | Some(Value::Null) => vec![], Some(Value::Array(a)) => a.iter().collect(), Some(one) => vec![one] };
    list.into_iter().map(|v| {
        let o = v.as_object().ok_or_else(|| EsError::parse("[rescore] must be an object"))?;
        if let Some(k) = o.keys().find(|k| !["window_size", "query"].contains(&k.as_str())) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in [rescore]; it has [query]"))) }
        let window = o.get("window_size").map_or(Ok(10), |w| w.as_u64().or_else(|| w.as_str()?.parse().ok()).ok_or_else(|| EsError::parse("[window_size] must be a whole number")))? as usize;
        if window > MAX_WINDOW { return Err(EsError::bad(format!("Rescore window [{window}] is too large. It must be less than [{MAX_WINDOW}]. This prevents allocating massive heaps for storing the results to be rescored."))) }
        let q = o.get("query").and_then(Value::as_object).ok_or_else(|| EsError::parse("missing rescore type"))?;
        if let Some(k) = q.keys().find(|k| !["rescore_query", "query_weight", "rescore_query_weight", "score_mode"].contains(&k.as_str())) { return Err(EsError::parse(format!("[query] unknown field [{k}]"))) }
        let number = |k: &str| q.get(k).map_or(Ok(1.0), |w| w.as_f64().or_else(|| w.as_str()?.parse().ok()).map(|w| w as f32).ok_or_else(|| EsError::parse(format!("[query] failed to parse field [{k}]"))));
        let mode = q.get("score_mode").map_or(Some("total"), Value::as_str).unwrap_or_default().to_lowercase();
        if !["total", "multiply", "avg", "max", "min"].contains(&mode.as_str()) { return Err(EsError::bad(format!("illegal score_mode [{mode}]"))) }
        let before = ctx.unscored.replace(false);
        let query = ctx.alone(|| ctx.query(q.get("rescore_query").ok_or_else(|| EsError::parse("Required [rescore_query]"))?));
        ctx.unscored.set(before);
        Ok(Rescore { window, query: query?, first: number("query_weight")?, second: number("rescore_query_weight")?, mode })
    }).collect()
}
impl Rescore {
    fn apply(&self, searcher: &Searcher, hits: &mut Vec<Hit>) -> Res<()> {
        let n = self.window.min(hits.len());
        let at: Vec<DocAddress> = hits[..n].iter().map(|h| h.addr).collect();
        for (h, s) in hits.iter_mut().zip(scores(searcher, &*self.query, &at, true)?) {
            let a = h.score * self.first;
            h.score = match s { None => a, Some(s) => { let b = s * self.second; match self.mode.as_str() { "multiply" => a * b, "avg" => (a + b) / 2.0, "max" => a.max(b), "min" => a.min(b), _ => a + b } } };
        }
        for h in &mut hits[n..] { h.score *= self.first }
        hits.sort_by(|a, b| compare(a, b, &[]));
        Ok(())
    }
}

/// The records that somebody may see, as a query of its own: nothing they ask for can change it.
fn visible(index: &Index, mapping: &Mapping, searcher: &Searcher, only: &Value) -> Res<Box<dyn Query>> {
    let ctx = Ctx::new(index, mapping, searcher, None);
    ctx.unscored.set(true);
    ctx.query(only)
}

/// A record as it is now, if whoever asks may see it.
pub fn record(index: &Index, id: &str, routing: Option<&str>, only: Option<&Value>) -> Res<Option<Found>> {
    index.check_open()?;
    if routing.is_none() && index.mapping().needs_routing() { return Err(needs_routing(&index.name, id)) }
    if only.is_none() { return index.get(id) }
    // Read and check it in one search, so it can't change in between.
    index.refresh_record(id)?;
    let mut found = search(index, &json!({"query": {"ids": {"values": [id]}}, "size": 1, "version": true, "seq_no_primary_term": true}), only)?;
    Ok(found["hits"]["hits"].as_array_mut().and_then(|h| h.pop()).map(|mut h| Found { version: h["_version"].as_u64().unwrap_or(1), seq: h["_seq_no"].as_u64().unwrap_or(0), routing: h["_routing"].as_str().map(str::to_string), source: h["_source"].take() }))
}

pub fn count(index: &Index, query: Option<&Value>, only: Option<&Value>) -> Res<u64> {
    index.check_open()?;
    let (mapping, searcher) = (index.mapping(), index.searcher());
    let ctx = Ctx::new(index, &mapping, &searcher, only);
    ctx.unscored.set(true);
    let mut q = match (query.filter(|q| !q.is_null()), only) { (None, None) => return Ok(searcher.num_docs()), (None, Some(_)) => ctx.query(&json!({"match_all": {}}))?, (Some(q), _) => ctx.query(q)? };
    if let Some(only) = only { q = within(q, visible(index, &mapping, &searcher, only)?) }
    let c = Collect { sort: vec![], limit: 0, after: None, keep_all: false, need_score: false, min_score: None, group: None };
    let n = searcher.search(&*q, &c)?.iter().map(|f| f.total).sum();
    ctx.check_failed()?;
    Ok(n)
}

/// Why a record has the score it has, or that a query doesn't match it.
pub fn explain(index: &Index, id: &str, query: &Value, only: Option<&Value>) -> Res<Option<Value>> {
    index.check_open()?;
    index.refresh_record(id)?;
    let (mapping, searcher) = (index.mapping(), index.searcher());
    let ctx = Ctx::new(index, &mapping, &searcher, only);
    let mut one = ctx.query(&json!({"ids": {"values": [id]}}))?;
    if let Some(only) = only { one = within(one, visible(index, &mapping, &searcher, only)?) }
    let found = matching(&searcher, &*one)?.iter().enumerate().find_map(|(s, d)| Some(DocAddress::new(s as u32, d.iter().next()?)));
    found.map(|at| crate::explain::explain(&ctx, query, at)).transpose()
}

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
