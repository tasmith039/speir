//! `function_score` and `boosting`: scores changed by a field, the time since a date, chance, or another query.
use crate::dates;
use crate::error::{EsError, Res};
use crate::geo::Point;
use crate::mapping::{self, FieldDef, Type, signed};
use crate::query::*;
use serde_json::{Map, Value};
use std::sync::{Arc, OnceLock};
use tantivy::columnar::Column;
use tantivy::query::{EnableScoring, Explanation, Query, Scorer, Weight};
use tantivy::{DocId, DocSet, Score, SegmentReader, TERMINATED, TantivyError};

/// An error that only comes up with a record, such as one without the field its score depends on.
pub type Failed = Arc<OnceLock<EsError>>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode { Multiply, Sum, Avg, First, Max, Min, Replace }
#[derive(Clone, Copy, Debug)]
enum Shape { Gauss, Exp, Linear }
#[derive(Clone, Copy, Debug)]
enum Many { Min, Max, Avg, Sum, Median }

#[derive(Clone, Debug)]
enum What {
    One,
    Field { from: Option<Numbers>, name: String, factor: f64, modifier: fn(f64) -> f64, missing: Option<f64> },
    Random { from: Option<Texts>, seed: i32 },
    /// How far a value is from `origin`. The number is what the distance is multiplied by or taken from.
    Decay { from: Numbers, shape: Shape, origin: f64, offset: f64, scale: f64, many: Many, at: Option<Point> },
}
#[derive(Clone, Debug)]
struct Function { filter: Option<Arc<dyn Query>>, what: What, weight: Option<f32> }

#[derive(Clone, Debug)]
pub struct Scores { query: Arc<dyn Query>, functions: Arc<Vec<Function>>, mode: Mode, join: Mode, max: f32, min: Option<f32>, failed: Failed }

/// A field's values as numbers, and as the text of them.
#[derive(Clone, Debug)]
struct Numbers { slot: String, ty: Type, whole_nanos: bool }
#[derive(Clone, Debug)]
enum Texts { Numbers(Numbers), Words(Arc<FieldDef>, String), Seq }
impl Numbers {
    fn of(&self, key: u64) -> f64 {
        let int = (key ^ (1 << 63)) as i64;
        match self.ty { Type::Float(_) => crate::columns::key_f64(key), Type::Unsigned => signed(int) as f64, Type::DateNanos(_) if !self.whole_nanos => int.div_euclid(1_000_000) as f64, _ => int as f64 }
    }
    fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Column<u64>>> { crate::columns::keys(r, &self.slot, crate::columns::scale(&self.ty)) }
}

impl Query for Scores {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Weight>> {
        let scored = scoring.is_scoring_enabled() || self.min.is_some();
        // A [min_score] needs the score, even where nothing else does.
        let inner = match scoring { EnableScoring::Disabled { searcher_opt: Some(s), .. } if scored => self.query.weight(EnableScoring::enabled_from_searcher(s))?, s => self.query.weight(s)? };
        let filters = self.functions.iter().map(|f| f.filter.as_ref().map(|q| match scoring { EnableScoring::Enabled { searcher, .. } => q.weight(EnableScoring::disabled_from_searcher(searcher)), off => q.weight(off) }).transpose()).collect::<tantivy::Result<_>>()?;
        Ok(Box::new(ScoresWeight { q: self.clone(), inner, filters, scored }))
    }
}
struct ScoresWeight { q: Scores, inner: Box<dyn Weight>, filters: Vec<Option<Box<dyn Weight>>>, scored: bool }
impl Weight for ScoresWeight {
    fn scorer(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Scorer>> {
        // The boost goes to the query inside: it's lost when the functions replace its score.
        let inner = self.inner.scorer(reader, boost)?;
        if !self.scored { return Ok(inner) }
        let mut functions = vec![];
        for (f, filter) in self.q.functions.iter().zip(&self.filters) {
            let values = match &f.what {
                What::One => Values::None,
                What::Field { from: Some(n), .. } | What::Decay { from: n, .. } => n.open(reader)?.map_or(Values::None, |c| Values::Numbers(n.clone(), c)),
                What::Field { from: None, .. } => Values::None,
                What::Random { from, .. } => match from {
                    None => Values::None,
                    Some(Texts::Seq) => Values::Seq(reader.fast_fields().u64(mapping::SEQ)?),
                    Some(Texts::Numbers(n)) => n.open(reader)?.map_or(Values::None, |c| Values::Numbers(n.clone(), c)),
                    Some(Texts::Words(f, slot)) => crate::columns::Words::open(reader, f, slot)?.map_or(Values::None, Values::Words),
                },
            };
            functions.push(Open { filter: filter.as_ref().map(|w| w.scorer(reader, 1.0)).transpose()?, what: f.what.clone(), weight: f.weight, values });
        }
        let mut s = ScoresScorer { inner, functions, mode: self.q.mode, join: self.q.join, max: self.q.max, min: self.q.min, failed: self.q.failed.clone(), now: 0.0 };
        s.settle();
        Ok(Box::new(s))
    }
    fn explain(&self, reader: &SegmentReader, doc: DocId) -> tantivy::Result<Explanation> {
        let mut s = self.scorer(reader, 1.0)?;
        if s.doc() > doc || s.seek(doc) != doc { return Err(TantivyError::InvalidArgument(format!("document {doc} doesn't match"))) }
        Ok(Explanation::new("function_score", s.score()))
    }
}

enum Values { None, Seq(Column<u64>), Numbers(Numbers, Column<u64>), Words(crate::columns::Words) }
struct Open { filter: Option<Box<dyn Scorer>>, what: What, weight: Option<f32>, values: Values }
struct ScoresScorer { inner: Box<dyn Scorer>, functions: Vec<Open>, mode: Mode, join: Mode, max: f32, min: Option<f32>, failed: Failed, now: f32 }

impl Open {
    fn applies(&mut self, doc: DocId) -> bool { self.filter.as_mut().is_none_or(|f| (if f.doc() < doc { f.seek(doc) } else { f.doc() }) == doc) }
    fn score(&self, doc: DocId, failed: &Failed) -> f64 {
        let fail = |e: EsError| { let _ = failed.set(e); 0.0 };
        let v = match &self.what {
            What::One => 1.0,
            What::Field { name, factor, modifier, missing, .. } => {
                let first = match &self.values { Values::Numbers(n, c) => c.values_for_doc(doc).min().map(|k| n.of(k)), _ => None };
                let Some(v) = first.or(*missing) else { return fail(EsError::bad(format!("Missing value for field [{name}]"))) };
                let v = v * factor;
                let out = modifier(v);
                if out < 0.0 { return fail(EsError::bad(format!("field value function must not produce negative scores, but got: [{out:?}] for field value: [{v:?}]"))) }
                out
            }
            What::Random { seed, .. } => {
                let text = match &self.values {
                    Values::Seq(c) => c.first(doc).map(|n| n.to_string()),
                    Values::Numbers(n, c) => c.values_for_doc(doc).min().map(|k| match n.ty { Type::Float(_) => crate::numbers::java_number(n.of(k)), _ => (n.of(k) as i64).to_string() }),
                    Values::Words(w) => w.of(doc).min().and_then(|o| w.text(o).ok()),
                    Values::None => None,
                };
                let hash = text.map_or(*seed as u32, |t| murmur3(t.as_bytes(), *seed as u32));
                ((hash & 0x00FF_FFFF) as f32 / (1 << 24) as f32) as f64
            }
            What::Decay { shape, origin, offset, scale, many, at, .. } => {
                let mut far: Vec<f64> = match &self.values {
                    Values::Numbers(_, c) if at.is_some() => c.values_for_doc(doc).map(|k| (crate::geo::distance(at.expect("just looked"), Point::of((k ^ (1 << 63)) as i64)) - offset).max(0.0)).collect(),
                    Values::Numbers(n, c) => c.values_for_doc(doc).map(|k| ((n.of(k) - origin).abs() - offset).max(0.0)).collect(),
                    _ => vec![],
                };
                let far = if far.is_empty() { 0.0 } else {
                    far.sort_by(f64::total_cmp);
                    let (sum, n) = (far.iter().sum::<f64>(), far.len());
                    match many { Many::Min => far[0], Many::Max => far[n - 1], Many::Sum => sum, Many::Avg => sum / n as f64, Many::Median => if n % 2 == 1 { far[n / 2] } else { (far[n / 2 - 1] + far[n / 2]) / 2.0 } }
                };
                match shape { Shape::Gauss => (0.5 * far.powi(2) / scale).exp(), Shape::Exp => (scale * far).exp(), Shape::Linear => ((scale - far) / scale).max(0.0) }
            }
        };
        self.weight.map_or(v, |w| v * w as f64)
    }
}

/// Like Java's, these don't lose what isn't a number, such as the logarithm of a negative one.
fn larger(a: f64, b: f64) -> f64 { if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) } }
fn smaller(a: f64, b: f64) -> f64 { if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) } }

impl ScoresScorer {
    /// Work out the score here, and go on from records whose score is too low.
    fn settle(&mut self) -> DocId {
        loop {
            let doc = self.inner.doc();
            if doc == TERMINATED { return doc }
            self.now = self.compute(doc);
            if self.min.is_none_or(|m| self.now >= m) { return doc }
            self.inner.advance();
        }
    }
    fn compute(&mut self, doc: DocId) -> f32 {
        let score = self.inner.score();
        let (mut factor, mut weights, mut any) = (1.0f64, 0.0f64, false);
        for f in &mut self.functions {
            if !f.applies(doc) { continue }
            let v = f.score(doc, &self.failed);
            weights += f.weight.unwrap_or(1.0) as f64;
            factor = match self.mode { _ if !any => v, Mode::Multiply => factor * v, Mode::Max => larger(factor, v), Mode::Min => smaller(factor, v), _ => factor + v };
            any = true;
            if self.mode == Mode::First { break }
        }
        if any && self.mode == Mode::Avg { factor = if weights != 0.0 { factor / weights } else { 1.0 } }
        if any && self.mode == Mode::Sum && weights == 0.0 { factor = 1.0 }
        let (score, capped) = (score as f64, smaller(factor, self.max as f64));
        let out = match self.join { Mode::Multiply => score * capped, Mode::Sum => score + capped, Mode::Avg => (capped + score) / 2.0, Mode::Max => larger(score, capped), Mode::Min => smaller(score, capped), Mode::Replace | Mode::First => capped } as f32;
        if out < 0.0 || out.is_nan() { let _ = self.failed.set(EsError::bad(format!("function score query returned an invalid score: {out:?} for doc: {doc}; score must be a non-negative real number"))); return 0.0 }
        out
    }
}
impl DocSet for ScoresScorer {
    fn advance(&mut self) -> DocId { self.inner.advance(); self.settle() }
    fn seek(&mut self, target: DocId) -> DocId { if target <= self.inner.doc() { return self.inner.doc() } self.inner.seek(target); self.settle() }
    fn doc(&self) -> DocId { self.inner.doc() }
    fn size_hint(&self) -> u32 { self.inner.size_hint() }
}
impl Scorer for ScoresScorer { fn score(&mut self) -> Score { self.now } }

/// MurmurHash3, the 32-bit one, by Austin Appleby, who put it in the public domain.
pub fn murmur3(data: &[u8], seed: u32) -> u32 {
    let scramble = |k: u32| k.wrapping_mul(0xcc9e_2d51).rotate_left(15).wrapping_mul(0x1b87_3593);
    let mut h = seed;
    let mut parts = data.chunks_exact(4);
    for p in &mut parts { h = (h ^ scramble(u32::from_le_bytes(p.try_into().unwrap()))).rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64) }
    let mut last = [0; 4];
    last[..parts.remainder().len()].copy_from_slice(parts.remainder());
    if !parts.remainder().is_empty() { h ^= scramble(u32::from_le_bytes(last)) }
    finish(h ^ data.len() as u32)
}
fn finish(mut h: u32) -> u32 { h = (h ^ (h >> 16)).wrapping_mul(0x85eb_ca6b); h = (h ^ (h >> 13)).wrapping_mul(0xc2b2_ae35); h ^ (h >> 16) }
/// Put things in the order that a Java HashMap goes through them, one that starts out with room for `size`.
pub fn java_order<T>(items: &mut [T], mut size: usize, name: impl Fn(&T) -> &str) {
    while items.len() * 4 > size * 3 { size *= 2 }
    items.sort_by_key(|t| { let h = java_hash(name(t)) as u32; (h ^ (h >> 16)) as usize & (size - 1) });
}
/// Java's `String.hashCode`.
pub fn java_hash(s: &str) -> i32 { s.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32)) }

/// "3d" in milliseconds.
pub fn duration(s: &str) -> Option<f64> {
    let s = s.trim();
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let unit = match &s[at..] { "nanos" => 1e-6, "micros" => 1e-3, "ms" => 1.0, "s" => 1e3, "m" => 6e4, "h" => 3.6e6, "d" => 8.64e7, _ => return None };
    let n: i64 = s[..at].trim().parse().ok()?;
    Some((n as f64 * unit).trunc())
}

fn modifier(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name { "none" => |v| v, "log" => f64::log10, "log1p" => |v| (v + 1.0).log10(), "log2p" => |v| (v + 2.0).log10(), "ln" => f64::ln, "ln1p" => f64::ln_1p, "ln2p" => |v| (v + 1.0).ln_1p(), "square" => |v| v.powi(2), "sqrt" => f64::sqrt, "reciprocal" => |v| 1.0 / v, _ => return None })
}
fn number(o: &Map<String, Value>, k: &str) -> Res<Option<f64>> {
    match o.get(k) { None | Some(Value::Null) => Ok(None), Some(v) => v.as_f64().or_else(|| v.as_str()?.parse().ok()).map(Some).ok_or_else(|| EsError::parse(format!("[{k}] must be a number, got {v}"))) }
}

const KINDS: [&str; 7] = ["weight", "field_value_factor", "random_score", "gauss", "exp", "linear", "script_score"];

impl Ctx<'_> {
    pub fn function_score(&self, body: &Value) -> Res<Q> {
        let o = object(body, "function_score")?;
        const REST: [&str; 8] = ["query", "functions", "score_mode", "boost_mode", "max_boost", "min_score", "boost", "_name"];
        if let Some(k) = o.keys().find(|k| !KINDS.contains(&k.as_str()) && !REST.contains(&k.as_str())) { return Err(EsError::parse(format!("failed to parse [function_score] query. field [{k}] is not supported by Speir"))) }
        let min = number(o, "min_score")?.map(|n| n as f32);
        // With a [min_score], scores matter even in a filter.
        let before = self.unscored.replace(self.unscored.get() && min.is_none());
        let query = o.get("query").map_or_else(|| Ok(constant(all(), 1.0)), |q| self.query(q));
        self.unscored.set(before);
        let mut functions = vec![];
        let single: Vec<&String> = o.keys().filter(|k| KINDS.contains(&k.as_str())).collect();
        match o.get("functions") {
            Some(list) => {
                if let Some(k) = single.first() { return Err(EsError::parse(format!("failed to parse [function_score] query. [you can either define [functions] array or a single function, not both. already found [functions] array, now encountering [{k}].]"))) }
                for f in list.as_array().ok_or_else(|| EsError::parse("[functions] must be a list"))? {
                    let f = object(f, "function_score")?;
                    if let Some(k) = f.keys().find(|k| !KINDS.contains(&k.as_str()) && !["filter", "_name"].contains(&k.as_str())) { return Err(EsError::parse(format!("failed to parse [function_score] query. field [{k}] is not supported by Speir"))) }
                    let filter = f.get("filter").map(|q| self.alone(|| self.filtering(|| self.unmarked(|| self.query(q))))).transpose()?;
                    if let (Some(n), Some(q)) = (f.get("_name"), &filter) { self.names.borrow_mut().push((text(n, "_name")?, q.box_clone())) }
                    let (what, weight) = self.function(f)?.ok_or_else(|| EsError::parse("failed to parse [function_score] query. an entry in functions list is missing a function."))?;
                    functions.push(Function { filter: filter.map(Into::into), what, weight });
                }
            }
            None => {
                if single.len() > 1 { return Err(EsError::parse(format!("failed to parse [function_score] query. already found function [{}], now encountering [{}]. use [functions] array if you want to define several functions.", single[0], single[1]))) }
                if let Some((what, weight)) = self.function(o)? { functions.push(Function { filter: None, what, weight }) }
            }
        }
        let mode = |k: &str, own: &str, name: &str| -> Res<Mode> {
            Ok(match o.get(k).map(|v| v.as_str().unwrap_or_default().to_lowercase()).as_deref().unwrap_or("multiply") { "multiply" => Mode::Multiply, "sum" => Mode::Sum, "avg" => Mode::Avg, "max" => Mode::Max, "min" => Mode::Min, s if s == own => if s == "first" { Mode::First } else { Mode::Replace }, s => return Err(EsError::bad(format!("No enum constant {name}.{}", s.to_uppercase()))) })
        };
        if query.as_ref().is_ok_and(is_never) { return query }
        let (mode, join) = (mode("score_mode", "first", "ScoreMode")?, mode("boost_mode", "replace", "CombineFunction")?);
        let max = number(o, "max_boost")?.map_or(f32::MAX, |n| n as f32);
        Ok(boosted(Box::new(Scores { query: query?.into(), functions: Arc::new(functions), mode, join, max, min, failed: self.failed.clone() }), boost(o)?))
    }

    pub fn boosting(&self, body: &Value) -> Res<Q> {
        let o = object(body, "boosting")?;
        check(o, "boosting", &["positive", "negative", "negative_boost"])?;
        let part = |k: &str| o.get(k).ok_or_else(|| EsError::parse(format!("[boosting] query requires '{k}' query to be set'")));
        let (positive, negative) = (self.query(part("positive")?)?, self.filtering(|| self.unmarked(|| self.query(part("negative")?)))?);
        let weight = number(o, "negative_boost")?.filter(|b| *b >= 0.0).ok_or_else(|| EsError::parse("[boosting] query requires 'negative_boost' to be set to be a positive value'"))? as f32;
        if is_never(&positive) { return Ok(positive) }
        let functions = Arc::new(vec![Function { filter: Some(negative.into()), what: What::One, weight: Some(weight) }]);
        Ok(boosted(Box::new(Scores { query: positive.into(), functions, mode: Mode::Multiply, join: Mode::Multiply, max: f32::MAX, min: None, failed: self.failed.clone() }), boost(o)?))
    }

    fn numbers(&self, f: &FieldDef, whole_nanos: bool) -> Res<Numbers> {
        if f.nested.is_some() { return Err(EsError::unsupported(format!("scores from [{}], in a nested field", f.path))) }
        Ok(Numbers { slot: f.values().map_err(|e| cant(e.reason))?.into(), ty: f.ty.clone(), whole_nanos })
    }

    /// The function in an object, if it has one. A [weight] can stand alone or beside another.
    fn function(&self, o: &Map<String, Value>) -> Res<Option<(What, Option<f32>)>> {
        let weight = number(o, "weight")?.map(|n| n as f32);
        if weight.is_some_and(|w| w < 0.0) { return Err(EsError::bad("[weight] cannot be negative for a filtering function")) }
        let mut found = o.iter().filter(|(k, _)| *k != "weight" && KINDS.contains(&k.as_str()));
        let Some((name, body)) = found.next() else { return Ok(weight.map(|w| (What::One, Some(w)))) };
        if let Some((other, _)) = found.next() { return Err(EsError::parse(format!("failed to parse function_score functions. already found [{name}], now encountering [{other}]."))) }
        let b = object(body, name)?;
        let only = |allowed: &[&str]| match b.keys().find(|k| !allowed.contains(&k.as_str())) { Some(k) => Err(EsError::parse(format!("Speir doesn't support [{k}] in [{name}]"))), None => Ok(()) };
        let what = match name.as_str() {
            "script_score" => return Err(EsError::unsupported("scripts, such as in [script_score]")),
            "field_value_factor" => {
                only(&["field", "factor", "modifier", "missing"])?;
                let field = text(b.get("field").ok_or_else(|| EsError::parse("[field_value_factor] required field 'field' missing"))?, name)?;
                let missing = number(b, "missing")?;
                let kind = b.get("modifier").map_or("none".into(), |m| m.as_str().unwrap_or_default().to_lowercase());
                let modifier = modifier(&kind).ok_or_else(|| EsError::bad(format!("No enum constant FieldValueFactorFunction.Modifier.{}", kind.to_uppercase())))?;
                let from = match self.mapping.field(&field) {
                    None if missing.is_none() => return Err(EsError::new(400, "query_shard_exception", format!("failed to create query: Unable to find a field mapper for field [{field}]. No 'missing' value defined."))),
                    None => None,
                    Some(f) if f.is_special() || matches!(f.ty, Type::Keyword { .. } | Type::Flattened { .. } | Type::Binary | Type::Ip) => return Err(cant(format!("[field_value_factor] needs numbers, and [{field}] is of type [{}]", f.type_name()))),
                    Some(f) => Some(self.numbers(&f, false)?),
                };
                What::Field { from, name: field, factor: number(b, "factor")?.unwrap_or(1.0) as f32 as f64, modifier, missing }
            }
            "random_score" => {
                only(&["seed", "field"])?;
                let given = match b.get("seed") { None => None, Some(Value::Number(n)) => Some(match n.as_i64() { Some(n) if n as i32 as i64 == n => n as i32, Some(n) => (n ^ ((n as u64 >> 32) as i64)) as i32, None => return Err(EsError::parse("random_score seed must be an int, long or string")) }), Some(Value::String(s)) => Some(java_hash(s)), Some(_) => return Err(EsError::parse("random_score seed must be an int, long or string")) };
                let from = match b.get("field").and_then(Value::as_str) {
                    None | Some(mapping::SEQ) => Texts::Seq,
                    Some(n) => {
                        let f = self.mapping.field(n).ok_or_else(|| cant(format!("Field [{n}] is not mapped on [{}] and cannot be used as a source of random numbers.", self.index.name)))?;
                        let numbers = self.numbers(&f, false)?;
                        if matches!(f.ty, Type::Unsigned | Type::DateNanos(_) | Type::Ip) || f.is_special() { return Err(EsError::unsupported(format!("[random_score] from [{n}] of type [{}]", f.type_name()))) }
                        if let Type::Keyword { .. } | Type::Flattened { .. } = f.ty { Texts::Words(f.clone(), numbers.slot) } else { Texts::Numbers(numbers) }
                    }
                };
                let seed = given.unwrap_or((self.now ^ (self.now >> 32)) as i32);
                let salt = java_hash(&self.index.name) << 10;
                What::Random { from: Some(from), seed: finish((seed ^ salt) as u32) as i32 }
            }
            _ => {
                let many = match b.get("multi_value_mode").map(|m| m.as_str().unwrap_or_default().to_lowercase()).as_deref() { None | Some("min") => Many::Min, Some("max") => Many::Max, Some("avg") => Many::Avg, Some("sum") => Many::Sum, Some("median") => Many::Median, Some(m) => return Err(EsError::bad(format!("Unknown MultiValueMode [{m}]"))) };
                let mut fields = b.iter().filter(|(k, _)| *k != "multi_value_mode");
                let (Some((field, spec)), None) = (fields.next(), fields.next()) else { return Err(EsError::parse(format!("Speir needs exactly one field in [{name}]"))) };
                let spec = object(spec, name)?;
                if let Some(k) = spec.keys().find(|k| !["origin", "scale", "offset", "decay"].contains(&k.as_str())) { return Err(EsError::parse(format!("Speir doesn't support [{k}] in [{name}]"))) }
                let f = self.mapping.field(field).ok_or_else(|| EsError::parse(format!("unknown field [{field}]")))?;
                let mut at = None;
                let (origin, scale, offset) = match f.date() {
                    None if matches!(f.ty, Type::Point { .. }) => {
                        let origin = spec.get("origin").map_or(Ok(Point { lat: 0.0, lon: 0.0 }), |v| crate::geo::point(v, true))?;
                        at = Some(origin);
                        let far = |k: &str| spec.get(k).map(|v| crate::geo::length(v, 1.0)).transpose();
                        (0.0, far("scale")?.ok_or_else(|| EsError::parse("[scale] must be set for geo fields."))?, far("offset")?.unwrap_or(0.0))
                    }
                    Some((formats, nanos)) => {
                        let origin = match spec.get("origin") { None => if nanos { self.now * 1_000_000 } else { self.now }, Some(v) => { let m = dates::parse_math(&text(v, name)?, formats, self.now, false).map_err(|e| cant(e.reason))?; if nanos { m.epoch_nanos().unwrap_or(0) } else { m.ms } } };
                        let time = |k: &str| -> Res<Option<f64>> { spec.get(k).map(|v| { let s = text(v, name)?; if s == "0" { return Ok(0.0) } duration(&s).ok_or_else(|| cant(format!("failed to parse setting [DecayFunctionParser.{k}] with value [{s}] as a time value: unit is missing or unrecognized"))) }).transpose() };
                        // Elasticsearch takes these as milliseconds even for a field of nanoseconds.
                        (origin as f64, time("scale")?.ok_or_else(|| EsError::parse("[scale] must be set for date fields."))?, time("offset")?.unwrap_or(0.0))
                    }
                    None => {
                        if !matches!(f.ty, Type::Int { .. } | Type::Float(_) | Type::Unsigned | Type::Bool) { return Err(cant(format!("field [{field}] is of type [{}], but only numeric types are supported.", f.type_name()))) }
                        let (Some(origin), Some(scale)) = (number(spec, "origin")?, number(spec, "scale")?) else { return Err(EsError::parse("both [scale] and [origin] must be set for numeric fields.")) };
                        (origin, scale, number(spec, "offset")?.unwrap_or(0.0))
                    }
                };
                let decay = number(spec, "decay")?.unwrap_or(0.5);
                if scale <= 0.0 { return Err(cant("function_score : scale must be > 0.0.".into())) }
                if decay <= 0.0 || decay >= 1.0 { return Err(cant("function_score : decay must be in the range [0..1].".into())) }
                if offset < 0.0 { return Err(cant("function_score : offset must be > 0.0".into())) }
                let shape = match name.as_str() { "gauss" => Shape::Gauss, "exp" => Shape::Exp, _ => Shape::Linear };
                let scale = match shape { Shape::Gauss => 0.5 * scale.powi(2) / decay.ln(), Shape::Exp => decay.ln() / scale, Shape::Linear => scale / (1.0 - decay) };
                What::Decay { from: self.numbers(&f, true)?, shape, origin, offset, scale, many, at }
            }
        };
        Ok(Some((what, weight)))
    }
    /// The first record that made a score impossible, once everything has been scored.
    pub fn check_failed(&self) -> Res<()> { self.failed.get().map_or(Ok(()), |e| Err(e.clone())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes() {
        assert_eq!((murmur3(b"", 0), murmur3(b"test", 0x9747_b28c), murmur3(b"Hello, world!", 0x9747_b28c)), (0, 0x704b_81dc, 0x2488_4cba));
        assert_eq!(java_hash("things"), -874_702_523);
        assert_eq!((duration("2d"), duration("15h"), duration("1.5h"), duration("5")), (Some(1.728e8), Some(5.4e7), None, None));
    }
}
