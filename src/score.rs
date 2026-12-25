//! `function_score` and `boosting`: scores changed by a field, the time since a date, chance, or another query.
use crate::dates;
use crate::error::{EsError, Res};
use crate::geo::Point;
use crate::mapping::{self, FieldDef, Type, signed};
use crate::late::{Check, Each, EachOpen, Late, Ready, Tell, Turn};
use crate::nested::{Objects, Test};
use crate::query::*;
use crate::runtime::{Got, Maker, Place};
use crate::scripts::Mine;
use crate::scripts::queries::Tried;
use serde_json::{Map, Value};
use std::sync::{Arc, OnceLock};
use tantivy::columnar::Column;
use tantivy::query::{EnableScoring, Query};
use tantivy::{DocId, Score, SegmentReader};

/// An error that only comes up with a record, such as one without the field its score depends on.
/// The first thing that went wrong while records were looked at. What a query says that limits an API key is run on records that
/// the key may not see, so what went wrong there isn't told.
#[derive(Clone, Debug, Default)]
pub struct Failed { first: Arc<OnceLock<EsError>>, secret: bool }
impl Failed {
    pub fn get(&self) -> Option<&EsError> { self.first.get() }
    pub fn set(&self, e: EsError) { let _ = self.first.set(if self.secret { EsError::new(400, "script_exception", "a script failed in the query that says which records this API key can see") } else { e }); }
    /// The same one, for the query of an API key.
    pub fn secret(&self) -> Failed { Failed { secret: true, ..self.clone() } }
    pub fn check(&self) -> Res<()> { self.get().map_or(Ok(()), |e| Err(e.clone())) }
}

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
    Script(Arc<Tried>),
    /// How far a value is from `origin`. The number is what the distance is multiplied by or taken from.
    Decay { from: Numbers, shape: Shape, origin: f64, offset: f64, scale: f64, many: Many, at: Option<Point> },
}
/// Which records, or which of their objects, a function is for.
#[derive(Clone, Debug)]
enum Only { Records(Arc<dyn Query>), Objects(Test) }
#[derive(Clone, Debug)]
struct Function { filter: Option<Only>, what: What, weight: Option<f32> }

/// What `function_score` and `boosting` make of a score.
#[derive(Clone, Debug)]
struct Scores { functions: Arc<Vec<Function>>, mode: Mode, join: Mode, max: f32, failed: Failed }

/// A field's values as numbers, and as the text of them.
#[derive(Clone, Debug)]
struct Numbers { slot: String, ty: Type, whole_nanos: bool, /** For objects: the column that says whose each value is. */ objects: Option<String>, /** What makes them, if it's a runtime field. */ made: Option<(Arc<FieldDef>, Place)> }
#[derive(Clone, Debug)]
enum Texts { Numbers(Numbers), Words(Arc<FieldDef>, Numbers), Seq }
impl Numbers {
    fn of(&self, key: u64) -> f64 {
        let int = (key ^ (1 << 63)) as i64;
        match self.ty { Type::Float(_) => crate::columns::key_f64(key), Type::Unsigned => signed(int) as f64, Type::DateNanos(_) if !self.whole_nanos => int.div_euclid(1_000_000) as f64, _ => int as f64 }
    }
    fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Column<u64>>> { crate::columns::keys(r, &self.slot, crate::columns::scale(&self.ty)) }
    fn values(&self, r: &SegmentReader) -> tantivy::Result<Values> {
        if let Some((f, place)) = &self.made { return Ok(Values::Made(self.clone(), Mine::new(place.maker(f, r)))) }
        Ok(self.open(r)?.map_or(Values::None, |c| Values::Numbers(self.clone(), c)))
    }
    fn whose(&self, r: &SegmentReader) -> tantivy::Result<Option<Column<i64>>> { Ok(self.objects.as_ref().map(|o| r.fast_fields().column_opt(o)).transpose()?.flatten()) }
}

impl Check for Scores {
    fn weight(&self, scoring: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>> {
        let filters = self.functions.iter().map(|f| f.filter.as_ref().and_then(|f| match f { Only::Records(q) => Some(q), Only::Objects(_) => None }).map(|q| Each::new(&**q, match scoring { EnableScoring::Enabled { searcher, .. } => EnableScoring::disabled_from_searcher(searcher), off => off })).transpose()).collect::<tantivy::Result<_>>()?;
        Ok(Box::new(ScoresReady { q: self.clone(), filters }))
    }
}
struct ScoresReady { q: Scores, filters: Vec<Option<Each>> }
impl Ready for ScoresReady {
    fn open(&self, reader: &SegmentReader, _: Score) -> tantivy::Result<Box<dyn Tell>> {
        let mut functions = vec![];
        for (f, filter) in self.q.functions.iter().zip(&self.filters) {
            let values = match &f.what {
                What::One => Values::None,
                What::Script(by) => Values::Script(by.open(reader, 1.0)?),
                What::Field { from: Some(n), .. } | What::Decay { from: n, .. } => n.values(reader)?,
                What::Field { from: None, .. } => Values::None,
                What::Random { from, .. } => match from {
                    None => Values::None,
                    Some(Texts::Seq) => Values::Seq(reader.fast_fields().u64(mapping::SEQ)?),
                    Some(Texts::Numbers(n)) => n.values(reader)?,
                    Some(Texts::Words(_, n)) if n.made.is_some() => n.values(reader)?,
                    Some(Texts::Words(f, n)) => crate::columns::Words::open(reader, f, &n.slot)?.map_or(Values::None, Values::Words),
                },
            };
            let whose = match &f.what { What::Field { from: Some(n), .. } | What::Decay { from: n, .. } | What::Random { from: Some(Texts::Numbers(n) | Texts::Words(_, n)), .. } => n.whose(reader)?, _ => None };
            let filter = match (&f.filter, filter) { (Some(Only::Objects(t)), _) => Some(Applies::Objects(Objects::open(t, None, reader)?)), (_, Some(w)) => Some(Applies::Records(w.open(reader)?)), _ => None };
            functions.push(Open { filter, object: 0, whose, what: f.what.clone(), weight: f.weight, values });
        }
        Ok(Box::new(ScoresTell { functions, mode: self.q.mode, join: self.q.join, max: self.q.max, failed: self.q.failed.clone() }))
    }
}

enum Values { None, Seq(Column<u64>), Numbers(Numbers, Column<u64>), Made(Numbers, Mine<Maker>), Words(crate::columns::Words), Script(Box<dyn Tell>) }
enum Applies { Records(EachOpen), Objects(Objects) }
struct Open { filter: Option<Applies>, object: i64, whose: Option<Column<i64>>, what: What, weight: Option<f32>, values: Values }
struct ScoresTell { functions: Vec<Open>, mode: Mode, join: Mode, max: f32, failed: Failed }

impl Open {
    fn applies(&mut self, doc: DocId) -> bool { match &mut self.filter { None => true, Some(Applies::Records(f)) => f.has(doc), Some(Applies::Objects(o)) => o.score(doc, self.object).is_some() } }
    /// Those of a record's values that are of the object it's about.
    fn mine<'a, T: 'a>(whose: Option<&'a Column<i64>>, doc: DocId, object: i64, all: impl Iterator<Item = T> + 'a) -> Box<dyn Iterator<Item = T> + 'a> { match whose { None => Box::new(all), Some(w) => Box::new(all.zip(w.values_for_doc(doc)).filter(move |(_, o)| *o == object).map(|v| v.0)) } }
    fn score(&mut self, doc: DocId, before: f32, failed: &Failed) -> f64 {
        let fail = |e: EsError| { failed.set(e); 0.0 };
        let (whose, object) = (self.whose.as_ref(), self.object);
        let mine = |c: &Column<u64>| -> Vec<u64> { Self::mine(whose, doc, object, c.values_for_doc(doc)).collect() };
        // Those of a runtime field are made now.
        let got = match &self.values { Values::Made(_, by) => match by.of(doc) { Ok(got) => Some(got), Err(e) => return fail(e) }, _ => None };
        let made = got.as_ref().map(Got::keys).unwrap_or_default();
        let v = match &self.what {
            What::One => 1.0,
            What::Script(_) => { let Values::Script(t) = &mut self.values else { return 1.0 }; t.about(object); t.tell(doc, &mut || before).unwrap_or(0.0) }
            What::Field { name, factor, modifier, missing, .. } => {
                let first = match &self.values { Values::Numbers(n, c) => mine(c).into_iter().min().map(|k| n.of(k)), Values::Made(n, _) => made.first().map(|k| n.of(*k)), _ => None };
                let Some(v) = first.or(*missing) else { return fail(EsError::bad(format!("Missing value for field [{name}]"))) };
                let v = v * factor;
                let out = modifier(v);
                if out < 0.0 { return fail(EsError::bad(format!("field value function must not produce negative scores, but got: [{out:?}] for field value: [{v:?}]"))) }
                out
            }
            What::Random { seed, .. } => {
                let number = |n: &Numbers, k: u64| match n.ty { Type::Float(_) => crate::numbers::java_number(n.of(k)), _ => (n.of(k) as i64).to_string() };
                let text = match &self.values {
                    Values::Made(n, _) => match &got { Some(Got::Words(w)) => w.first().cloned(), _ => made.first().map(|k| number(n, *k)) },
                    Values::Seq(c) => c.first(doc).map(|n| n.to_string()),
                    Values::Numbers(n, c) => mine(c).into_iter().min().map(|k| number(n, k)),
                    Values::Words(w) => Self::mine(whose, doc, object, w.of(doc)).min().and_then(|o| w.text(o).ok()),
                    Values::None | Values::Script(_) => None,
                };
                let hash = text.map_or(*seed as u32, |t| murmur3(t.as_bytes(), *seed as u32));
                ((hash & 0x00FF_FFFF) as f32 / (1 << 24) as f32) as f64
            }
            What::Decay { shape, origin, offset, scale, many, at, .. } => {
                let (n, own) = match &self.values { Values::Numbers(n, c) => (Some(n), mine(c)), Values::Made(n, _) => (Some(n), made), _ => (None, vec![]) };
                let mut far: Vec<f64> = n.into_iter().flat_map(|n| own.iter().map(move |k| (match at { Some(at) => crate::geo::distance(*at, Point::of((k ^ (1 << 63)) as i64)), None => (n.of(*k) - origin).abs() } - offset).max(0.0))).collect();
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

impl ScoresTell {
    fn compute(&mut self, doc: DocId, score: f32) -> f32 {
        let (mut factor, mut weights, mut any) = (1.0f64, 0.0f64, false);
        for f in &mut self.functions {
            if !f.applies(doc) { continue }
            let v = f.score(doc, score, &self.failed);
            weights += f.weight.unwrap_or(1.0) as f64;
            factor = match self.mode { _ if !any => v, Mode::Multiply => factor * v, Mode::Max => larger(factor, v), Mode::Min => smaller(factor, v), _ => factor + v };
            any = true;
            if self.mode == Mode::First { break }
        }
        if any && self.mode == Mode::Avg { factor = if weights != 0.0 { factor / weights } else { 1.0 } }
        if any && self.mode == Mode::Sum && weights == 0.0 { factor = 1.0 }
        let (score, capped) = (score as f64, smaller(factor, self.max as f64));
        let out = match self.join { Mode::Multiply => score * capped, Mode::Sum => score + capped, Mode::Avg => (capped + score) / 2.0, Mode::Max => larger(score, capped), Mode::Min => smaller(score, capped), Mode::Replace | Mode::First => capped } as f32;
        if out < 0.0 || out.is_nan() { self.failed.set(EsError::bad(format!("function score query returned an invalid score: {out:?} for doc: {doc}; score must be a non-negative real number"))); return 0.0 }
        out
    }
}
impl Tell for ScoresTell {
    fn tell(&mut self, doc: DocId, before: &mut dyn FnMut() -> Score) -> Option<f64> { Some(f64::from(self.compute(doc, before()))) }
    fn about(&mut self, object: i64) { for f in &mut self.functions { f.object = object } }
}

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
pub fn finish(mut h: u32) -> u32 { h = (h ^ (h >> 16)).wrapping_mul(0x85eb_ca6b); h = (h ^ (h >> 13)).wrapping_mul(0xc2b2_ae35); h ^ (h >> 16) }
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
    /// What a `function_score` asks for, as far as it's known, and its lowest score.
    pub fn functions_of<'v>(&self, body: &'v Value) -> Res<(&'v Map<String, Value>, Option<f32>)> {
        let o = object(body, "function_score")?;
        const REST: [&str; 8] = ["query", "functions", "score_mode", "boost_mode", "max_boost", "min_score", "boost", "_name"];
        if let Some(k) = o.keys().find(|k| !KINDS.contains(&k.as_str()) && !REST.contains(&k.as_str())) { return Err(EsError::parse(format!("failed to parse [function_score] query. field [{k}] is not supported by Speir"))) }
        Ok((o, number(o, "min_score")?.map(|n| n as f32)))
    }
    pub fn function_score(&self, body: &Value) -> Res<Q> {
        let (o, min) = self.functions_of(body)?;
        // With a [min_score], scores matter even in a filter.
        let before = self.unscored.replace(self.unscored.get() && min.is_none());
        let query = o.get("query").map_or_else(|| Ok(constant(all(), 1.0)), |q| self.query(q));
        self.unscored.set(before);
        let query = query?;
        let by = self.scores(o)?;
        if is_never(&query) { return Ok(query) }
        // The boost goes to the query inside: it's lost when the functions replace its score.
        Ok(boosted(Box::new(Late::turned(self.guarded(query)?, Turn { by, least: min, inside: true })), boost(o)?))
    }
    /// The name of a function, or else that of its filter, is for what the function gives.
    fn name_function(&self, f: &Map<String, Value>, filter: Option<&Only>, what: &What, weight: Option<f32>, before: usize) -> Res<()> {
        let own = f.get("filter").and_then(Value::as_object).and_then(|o| o.iter().next()).and_then(|(k, b)| crate::query::names_of(k, b.as_object()?).last());
        // Those of the queries inside the filter were added before its own.
        if own.is_some() && self.names.borrow().len() > before { self.names.borrow_mut().pop(); }
        let Some(name) = f.get("_name").or(own) else { return Ok(()) };
        let found = match filter { Some(Only::Records(q)) => q.box_clone(), _ => all() };
        let by = Scores { functions: Arc::new(vec![Function { filter: None, what: what.clone(), weight }]), mode: Mode::First, join: Mode::Replace, max: f32::MAX, failed: self.failed.clone() };
        let q = Late::turned(self.guarded(constant(found, 1.0))?, Turn { by: Arc::new(by), least: None, inside: true });
        self.functions.borrow_mut().push((text(name, "_name")?, Box::new(q)));
        Ok(())
    }
    /// Which records a function is for, or which objects of a nested field. The [inner_hits] in it aren't shown.
    fn only(&self, q: &Value, name: Option<&Value>) -> Res<Only> { self.alone(|| self.part_of(q, name)) }
    fn part_of(&self, q: &Value, name: Option<&Value>) -> Res<Only> {
        let quiet = |q: &dyn Fn() -> Res<Only>| self.filtering(|| self.unmarked(q));
        if let Some(path) = &self.nested {
            let Only::Objects(t) = quiet(&|| Ok(Only::Objects(self.test(path, q)?)))? else { unreachable!("it's about objects") };
            if let Some(n) = name { self.tests.borrow_mut().push((text(n, "_name")?, path.clone(), t.clone())) }
            return Ok(Only::Objects(t))
        }
        quiet(&|| Ok(Only::Records(self.query(q)?.into())))
    }
    /// The functions of a `function_score`.
    pub fn scores(&self, o: &Map<String, Value>) -> Res<Arc<dyn Check>> {
        let mut functions = vec![];
        let single: Vec<&String> = o.keys().filter(|k| KINDS.contains(&k.as_str())).collect();
        match o.get("functions") {
            Some(list) => {
                if let Some(k) = single.first() { return Err(EsError::parse(format!("failed to parse [function_score] query. [you can either define [functions] array or a single function, not both. already found [functions] array, now encountering [{k}].]"))) }
                for f in list.as_array().ok_or_else(|| EsError::parse("[functions] must be a list"))? {
                    let f = object(f, "function_score")?;
                    if let Some(k) = f.keys().find(|k| !KINDS.contains(&k.as_str()) && !["filter", "_name"].contains(&k.as_str())) { return Err(EsError::parse(format!("failed to parse [function_score] query. field [{k}] is not supported by Speir"))) }
                    let before = self.names.borrow().len();
                    let filter = f.get("filter").map(|q| self.only(q, f.get("_name"))).transpose()?;
                    let (what, weight) = self.function(f)?.ok_or_else(|| EsError::parse("failed to parse [function_score] query. an entry in functions list is missing a function."))?;
                    if self.nested.is_none() { self.name_function(f, filter.as_ref(), &what, weight, before)? }
                    functions.push(Function { filter, what, weight });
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
        let (mode, join) = (mode("score_mode", "first", "ScoreMode")?, mode("boost_mode", "replace", "CombineFunction")?);
        let max = number(o, "max_boost")?.map_or(f32::MAX, |n| n as f32);
        Ok(Arc::new(Scores { functions: Arc::new(functions), mode, join, max, failed: self.failed.clone() }))
    }

    /// What a `boosting` query looks for, and what it makes of the scores.
    pub fn boosting_of<'v>(&self, body: &'v Value) -> Res<(&'v Map<String, Value>, &'v Value, Arc<dyn Check>)> {
        let o = object(body, "boosting")?;
        check(o, "boosting", &["positive", "negative", "negative_boost"])?;
        let part = |k: &str| o.get(k).ok_or_else(|| EsError::parse(format!("[boosting] query requires '{k}' query to be set'")));
        let (positive, negative) = (part("positive")?, self.part_of(part("negative")?, None)?);
        let weight = number(o, "negative_boost")?.filter(|b| *b >= 0.0).ok_or_else(|| EsError::parse("[boosting] query requires 'negative_boost' to be set to be a positive value'"))? as f32;
        let functions = Arc::new(vec![Function { filter: Some(negative), what: What::One, weight: Some(weight) }]);
        Ok((o, positive, Arc::new(Scores { functions, mode: Mode::Multiply, join: Mode::Multiply, max: f32::MAX, failed: self.failed.clone() })))
    }
    pub fn boosting(&self, body: &Value) -> Res<Q> {
        let (o, positive, by) = self.boosting_of(body)?;
        let positive = self.query(positive)?;
        if is_never(&positive) { return Ok(positive) }
        Ok(boosted(Box::new(Late::turned(positive, Turn { by, least: None, inside: true })), boost(o)?))
    }

    fn numbers(&self, f: &FieldDef, whole_nanos: bool) -> Res<Numbers> {
        if f.made.is_some() {
            if self.nested.is_some() { return Err(crate::runtime::inside_nested(f)) }
            return Ok(Numbers { slot: String::new(), ty: f.ty.clone(), whole_nanos, objects: None, made: Some((Arc::new(f.clone()), self.making())) })
        }
        if f.nested.is_some() && self.nested.is_none() { return Err(EsError::unsupported(format!("scores from [{}], in a nested field", f.path))) }
        // Objects have none of what's in their record or in the objects of another field.
        let slot = if f.nested == self.nested { f.values().map_err(|e| cant(e.reason))?.into() } else { String::new() };
        Ok(Numbers { slot, ty: f.ty.clone(), whole_nanos, objects: self.mapping.objects_slot(f).map(Into::into), made: None })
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
            "script_score" => What::Script(Arc::new(self.script_function(b)?)),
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
                        if let Type::Keyword { .. } | Type::Flattened { .. } = f.ty { Texts::Words(f.clone(), numbers) } else { Texts::Numbers(numbers) }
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
    pub fn check_failed(&self) -> Res<()> { self.failed.check() }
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
