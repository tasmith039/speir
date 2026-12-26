//! The values that are counted: of a field, in records or in the objects of a nested field, with what stands in for
//! those that have none.
use super::worked::{Worked, words as plain_words};
use super::{Agg, Level, len, places};
use crate::columns::{Nums, Words, floats, starts};
use crate::dates::{self, Format};
use crate::docs::{BATCH, Docs};
use crate::error::{EsError, Res};
use crate::mapping::{self, FieldDef, Kind, Type, Typed, signed};
use crate::numbers::{Decimal, java_number};
use crate::ranges::Span;
use crate::scripts::records::Records;
use crate::search::Matches;
use crate::zones::Zone;
use serde_json::{Value, json};
use std::fmt::Debug;
use std::rc::Rc;
use std::sync::Arc;
use tantivy::columnar::Column;

/// Aggregations that can be of words. (To Elasticsearch, vectors are words that it can't read.)
const WORDY: [&str; 9] = ["terms", "rare_terms", "significant_terms", "multi_terms", "value_count", "cardinality", "missing", "composite", "string_stats"];

/// One value, which can be compared with those of other segments and indexes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum One { Text(String), Int(i64), Float(Coded) }
/// A fraction as a number in the same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Coded(pub u64);
impl Coded {
    pub fn of(v: f64) -> Self { Coded(if v.is_sign_negative() { !v.to_bits() } else { v.to_bits() ^ (1 << 63) }) }
    pub fn float(self) -> f64 { f64::from_bits(if self.0 >> 63 == 1 { self.0 ^ (1 << 63) } else { !self.0 }) }
}
impl One {
    pub fn float(v: f64) -> Self { One::Float(Coded::of(v)) }
    pub fn as_f64(&self) -> f64 { match self { One::Int(n) => *n as f64, One::Float(c) => c.float(), One::Text(_) => f64::NAN } }
    pub fn json(&self, family: Family) -> Value { match self { One::Text(t) if family == Family::Ip => json!(crate::ip::text(t)), One::Text(t) => json!(t), One::Int(n) if family == Family::Unsigned => json!(signed(*n)), One::Int(n) => json!(n), One::Float(c) if !c.float().is_finite() => json!(java_number(c.float())), One::Float(c) => json!(c.float()) } }
}

pub enum Col { Text(Words), Int(Nums<i64>, Scale), Float(Nums<f64>), Spans(Spans), Empty,
    /// Every record has this one, such as the name of its index.
    Same(One),
}
/// The lowest and highest values of ranges, in two columns.
pub enum Spans { Numbers(Nums<i64>, Nums<i64>), Words(Words, Words) }
impl Spans {
    pub fn has(&self, d: u32) -> bool { match self { Spans::Numbers(l, _) => l.first(d).is_some(), Spans::Words(l, _) => l.has(d) } }
    /// The different ranges of a record, with numbers in place of words.
    pub fn of(&self, d: u32) -> Vec<(i64, i64)> {
        let mut all: Vec<(i64, i64)> = match self { Spans::Numbers(l, h) => l.of(d).zip(h.of(d)).collect(), Spans::Words(l, h) => l.of(d).map(|o| o as i64).zip(h.of(d).map(|o| o as i64)).collect() };
        if all.len() > 1 { all.sort_unstable(); all.dedup() }
        all
    }
    pub fn text(&self, (a, b): (i64, i64)) -> Res<(String, String)> { Ok(match self { Spans::Numbers(..) => (a.to_string(), b.to_string()), Spans::Words(l, h) => (l.text(a as u64)?, h.text(b as u64)?) }) }
}
/// Nanoseconds are counted by the millisecond, as Elasticsearch does.
#[derive(Clone, Copy)]
pub struct Scale { nanos: bool, unsigned: bool }
impl Scale {
    pub const PLAIN: Scale = Scale { nanos: false, unsigned: false };
    #[inline] pub fn of(self, v: i64) -> i64 { if self.nanos { v.div_euclid(1_000_000) } else { v } }
    #[inline] pub fn float(self, v: i64) -> f64 { if self.unsigned { signed(v) as f64 } else { self.of(v) as f64 } }
}
/// A field's values in one segment, and what counts for records without any.
pub struct Vals { pub col: Rc<Col>, pub missing: Option<One> }
impl Vals {
    pub fn has(&self, d: u32) -> bool { self.missing.is_some() || match &*self.col { Col::Text(c) => c.has(d), Col::Int(c, _) => c.first(d).is_some(), Col::Float(c) => c.first(d).is_some(), Col::Spans(c) => c.has(d), Col::Same(_) => true, Col::Empty => false } }
    pub fn each_f64(&self, docs: &Docs, mut f: impl FnMut(u32, f64)) {
        let missing = self.missing.as_ref().map(One::as_f64);
        match &*self.col {
            Col::Int(c, scale) => each_value(c, docs, missing, |v| scale.float(v), f),
            Col::Float(c) => each_value(c, docs, missing, |v| v, f),
            Col::Same(v) => { let v = v.as_f64(); for d in docs { f(d, v) } }
            Col::Text(_) | Col::Spans(_) | Col::Empty => {}
        }
    }
    /// The values of one record.
    pub fn of_f64(&self, d: u32, out: &mut Vec<f64>) {
        out.clear();
        match &*self.col { Col::Int(c, scale) => out.extend(c.of(d).map(|v| scale.float(v))), Col::Float(c) => out.extend(c.of(d)), Col::Same(v) => out.push(v.as_f64()), _ => {} }
        if out.is_empty() && let Some(m) = &self.missing { out.push(m.as_f64()) }
    }
    /// How many values these records have, a word that an object has twice counting once.
    pub fn count(&self, docs: &Docs) -> u64 {
        let mut n = 0;
        match &*self.col { Col::Text(c) => every_word(c, docs, self.missing.is_some(), |_, _| n += 1), Col::Same(_) => n = docs.len() as u64,
            // The ranges of a record are one value.
            Col::Spans(c) => n = docs.iter().filter(|d| c.has(*d)).count() as u64,
            _ => self.each_f64(docs, |_, _| n += 1) }
        n
    }
}

/// Every word of these records, by number: `None` for a record that has none, if those are asked for.
pub fn each_word(c: &Words, docs: &Docs, without: bool, mut f: impl FnMut(u32, Option<u64>)) {
    if !c.many() { return each_batch(c.ords(), docs, |d, v| if v.is_some() || without { f(d, v) }) }
    let mut seen = vec![];
    for d in docs {
        let mut any = false;
        if c.repeats() { seen.clear(); for o in c.of(d) { if !seen.contains(&o) { seen.push(o); any = true; f(d, Some(o)) } } } else { for o in c.of(d) { any = true; f(d, Some(o)) } }
        if !any && without { f(d, None) }
    }
}
/// The same, with those that a script gave several times counted each time.
pub fn every_word(c: &Words, docs: &Docs, without: bool, mut f: impl FnMut(u32, Option<u64>)) {
    if !c.again { return each_word(c, docs, without, f) }
    for d in docs { let mut any = false; for o in c.of(d) { any = true; f(d, Some(o)) } if !any && without { f(d, None) } }
}
/// Call `add` with each different value of a record, or with what stands in for none.
pub fn distinct(values: impl Iterator<Item = u64>, missing: Option<u64>, seen: &mut Vec<u64>, add: &mut impl FnMut(u64)) {
    seen.clear();
    for v in values { if !seen.contains(&v) { seen.push(v); add(v) } }
    if seen.is_empty() && let Some(m) = missing { add(m) }
}
/// Every value of these records.
pub fn each_value<T: PartialOrd + Copy + Default + Debug + Send + Sync + 'static, U: Copy>(c: &Nums<T>, docs: &Docs, missing: Option<U>, of: impl Fn(T) -> U, mut f: impl FnMut(u32, U)) {
    if !c.many() { return each_batch(&c.column, docs, |d, v| if let Some(v) = v.map(&of).or(missing) { f(d, v) }) }
    for d in docs {
        let mut any = false;
        for v in c.of(d) { any = true; f(d, of(v)) }
        if !any && let Some(v) = missing { f(d, v) }
    }
}
/// The value of each of these records, which have one at most, a batch at a time.
fn each_batch<T: PartialOrd + Copy + Default + Debug + Send + Sync + 'static>(c: &Column<T>, docs: &Docs, mut f: impl FnMut(u32, Option<T>)) {
    let mut found = [None; BATCH];
    docs.batches(|batch| {
        let found = &mut found[..batch.len()];
        found.fill(None);
        c.first_vals(batch, found);
        for (d, v) in batch.iter().zip(found) { f(*d, *v) }
    });
}

/// How a field's values are written, when that's not as a number.
#[derive(Clone)]
pub enum Shown { Date(Vec<Format>, Option<Arc<Zone>>), Bool, Number(Decimal),
    /// An `unsigned_long`, which Elasticsearch writes as a fraction beside the number.
    Plain,
}
impl Shown {
    pub fn text(&self, v: f64) -> String {
        match self { Shown::Date(f, zone) => dates::show_in(v as i64, 0, f, zone.as_deref()), Shown::Bool => (v != 0.0).to_string(), Shown::Number(d) => d.show(v), Shown::Plain => java_number(v) }
    }
    /// The same as part of a longer answer, where Elasticsearch leaves out the quotes for some.
    pub fn json(&self, v: f64) -> Value { match self { Shown::Bool => json!(v != 0.0), Shown::Plain => json!(v), Shown::Date(..) if [i64::MIN, i64::MAX].contains(&(v as i64)) => Value::Null, s => json!(s.text(v)) } }
}
/// Whether this is text with a number in it.
pub fn number(v: &Value) -> Option<f64> { v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()) }

/// What the field of an aggregation is in each index. `None` where it isn't mapped, which gives an empty result as in Elasticsearch.
pub type Fields = Vec<Option<Arc<FieldDef>>>;
/// Which index's date format counts, when they differ.
#[derive(Clone, Copy, PartialEq)]
pub enum Lead { First, FirstMapped }
/// How the values of a field are compared, if it's not the same type everywhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Family { Text, Ip, Int, Unsigned, Float }

/// The part of an aggregation that says which values it's about. Most have one field, and some have one of these for each of several.
pub struct Wanted<'a> { pub body: &'a Value, pub fields: Fields, pub missing: Option<Value>, pub words: bool, /** Values that a script works out. The fields only say how to read those then. */ pub worked: Option<Worked> }

impl<'a> Wanted<'a> {
    /// No field at all, in this many indexes.
    pub fn none(body: &'a Value, n: usize) -> Self { Wanted { body, fields: vec![None; n], missing: None, words: false, worked: None } }
}

impl<'a> Agg<'a> {
    pub fn of_index(&self, body: &Value) -> bool { body["field"] == mapping::INDEX && ["terms", "value_count", "cardinality", "missing", "composite", "multi_terms"].contains(&self.kind) }
    pub fn fields(&self, body: &'a Value) -> Res<Wanted<'a>> {
        let script = body.get("script");
        let n = match body.get("field") { None | Some(Value::Null) if script.is_some() => None, None | Some(Value::Null) => return Err(EsError::bad("Required one of fields [field, script], but none were specified.")), Some(f) => Some(f.as_str().ok_or_else(|| EsError::parse(format!("[{}] needs a [field]", self.kind)))?) };
        let missing = body.get("missing").filter(|m| !m.is_null()).cloned();
        let words = ["terms", "cardinality", "value_count", "string_stats", "rare_terms", "significant_terms", "multi_terms", "missing"].contains(&self.kind);
        if missing.as_ref().is_some_and(|m| m.is_object() || m.is_array()) { return Err(EsError::parse(format!("[missing] in [{}] must be a single value", self.name))) }
        let ty = self.value_type(body)?;
        let Some(n) = n else { return self.scripted(body, &body["script"], missing, None, ty) };
        if self.of_index(body) && script.is_none() { return Ok(Wanted { body, fields: vec![None; self.over.ctxs.len()], missing, words, worked: None }) }
        if n == mapping::INDEX && script.is_some() { return Err(EsError::unsupported(format!("[script] on [{n}]"))) }
        if mapping::METADATA.contains(&n) && ![mapping::IGNORED, mapping::ROUTING].contains(&n) { return Err(EsError::unsupported(format!("aggregating on [{n}]"))) }
        let own = if script.is_some() { None } else { ty.clone() };
        let fields = self.over.each(|c| { let f = c.mapping.valued(n); if let Some(f) = &f { if let Type::Vector(_) = f.ty && !WORDY.contains(&self.kind) { return Err(self.wrong(f)) } if f.made.is_none() { f.values()?; } if !self.fits(f) { return Err(self.wrong(f)) } } Ok(f.or_else(|| own.clone().map(|ty| Arc::new(FieldDef::unmapped(n, ty))))) })?;
        if let Some(s) = script { return self.scripted(body, s, missing, Some(fields), ty) }
        Ok(Wanted { body, fields, missing, words, worked: None })
    }
    /// What the request says the values are, where the mapping doesn't.
    fn value_type(&self, body: &Value) -> Res<Option<Type>> {
        Ok(match body.get("value_type") { None | Some(Value::Null) => None, Some(t) => Some(match t.as_str() {
            Some("number" | "numeric") if body.get("script").is_none() => Type::Float(mapping::Precision::Double),
            Some("long" | "integer" | "short" | "byte" | "number" | "numeric") => Type::Int { name: "long", min: i64::MIN, max: i64::MAX },
            Some("double" | "float") => Type::Float(mapping::Precision::Double),
            Some("date") => Type::Date(dates::default_formats()),
            Some("boolean") => Type::Bool,
            Some("string") => plain_words(),
            Some("ip") => Type::Ip,
            _ => return Err(EsError::new(400, "x_content_parse_exception", format!("[{}] failed to parse field [value_type]", self.kind)).with(json!({"caused_by": {"type": "illegal_argument_exception", "reason": format!("Unknown value type [{}]", t.as_str().map_or_else(|| t.to_string(), str::to_string))}}))),
        }) })
    }
    /// Whether an aggregation can be of points, shapes and ranges, or only of those.
    fn fits(&self, f: &FieldDef) -> bool {
        let plain = ["value_count", "cardinality", "missing"].contains(&self.kind);
        match f.ty { Type::Point { .. } => plain || places::PLACES.contains(&self.kind), Type::Shape { .. } => self.kind == "geo_bounds", Type::Range(_) => plain || ["histogram", "date_histogram"].contains(&self.kind), _ => !places::PLACES.contains(&self.kind) }
    }
    /// The same for aggregations of numbers.
    pub fn number_fields(&self, body: &'a Value) -> Res<Wanted<'a>> {
        let w = self.fields(body)?;
        let mut of = w.fields.iter();
        self.over.each(|_| match of.next().and_then(Option::as_ref) {
            Some(f) if self.kind == "histogram" && f.ty == Type::Range(Span::Ip) => Err(EsError::bad("Expected numeric range type but found non-numeric range [ip_range]").alone()),
            Some(f) if self.kind == "date_histogram" && let Type::Range(s) = &f.ty && !matches!(s, Span::Date(_)) => Err(EsError::bad(format!("Expected date range type but found range type [{}]", s.name())).alone()),
            Some(f) if f.kind() == Kind::Keyword || matches!(f.ty, Type::Bool) && ["date_histogram", "auto_date_histogram"].contains(&self.kind) || ["median_absolute_deviation", "boxplot"].contains(&self.kind) && (f.ty == Type::Bool || f.date().is_some()) => Err(self.wrong(f)),
            _ => Ok(()),
        })?;
        if w.missing.is_some() && w.fields.iter().flatten().any(|f| f.ty == Type::Unsigned) { return Err(EsError::unsupported(format!("[missing] in [{}], on an unsigned_long", self.name))) }
        Ok(w)
    }
    pub fn wrong(&self, f: &FieldDef) -> EsError { EsError::bad(format!("Field [{}] of type [{}] is not supported for aggregation [{}]", f.path, f.type_name(), self.kind)).alone() }

    pub fn family(&self, w: &Wanted) -> Res<Family> {
        if self.of_index(w.body) { return Ok(Family::Text) }
        let fields = &w.fields;
        let mut all = fields.iter().flatten().map(|f| match f.kind() { _ if f.ty == Type::Ip => Family::Ip, Kind::Keyword => Family::Text, Kind::Float => Family::Float, _ if f.ty == Type::Unsigned => Family::Unsigned, _ => Family::Int });
        let first = all.next().unwrap_or(if w.words && w.missing.is_some() { Family::Text } else { Family::Int });
        // Elasticsearch writes the large numbers as dates or booleans, and then can't send them.
        if fields.iter().flatten().any(|f| f.ty == Type::Unsigned) && fields.iter().flatten().any(|f| f.ty == Type::Bool || f.date().is_some()) { return Err(EsError::unsupported(format!("[{}] on a field that's an unsigned_long in one index and a date or a boolean in another", self.kind))) }
        let family = all.try_fold(first, |a, b| match (a, b) {
            _ if a == b => Ok(a),
            (Family::Ip, _) | (_, Family::Ip) => Err(EsError::unsupported(format!("[{}] on a field that's an ip in one index and something else in another", self.kind))),
            (Family::Text, _) | (_, Family::Text) => Err(EsError::bad(format!("Merging/Reducing the aggregations failed when computing the aggregation [{}] because the field you gave in the aggregation query existed as two different types in two different indices", self.name))),
            _ => Ok(Family::Float),
        })?;
        if w.worked.as_ref().is_some_and(Worked::fractions) { return Ok(Family::Float) }
        // A fraction in place of what's missing makes them all fractions.
        Ok(if family == Family::Int && self.stand_ins(w)?.iter().any(|m| matches!(m, Some(One::Float(_)))) { Family::Float } else { family })
    }
    /// What [missing] is in each index.
    fn stand_ins(&self, w: &Wanted) -> Res<Vec<Option<One>>> {
        let Some(v) = &w.missing else { return Ok(vec![None; self.over.ctxs.len()]) };
        let plain = || One::Text(v.as_str().map_or_else(|| v.to_string(), str::to_string));
        let wrong = || EsError::new(400, "number_format_exception", format!("For input string: \"{}\"", v.as_str().map_or_else(|| v.to_string(), str::to_string))).alone();
        let mut of = w.fields.iter();
        let fractions = |m: One| if let One::Int(n) = m && w.worked.as_ref().is_some_and(Worked::fractions) { One::float(n as f64) } else { m };
        self.over.each(|c| Ok(Some(fractions(match of.next().and_then(Option::as_ref) {
            Some(f) if matches!(f.ty, Type::Range(_)) => return Err(EsError::bad("Can't apply missing values on a class org.elasticsearch.search.aggregations.support.ValuesSource$Range")),
            Some(f) if let Type::Point { height } = f.ty => One::Int(crate::geo::point(v, height)?.code()),
            None if w.words => plain(),
            Some(f) if f.ty == Type::Ip => One::Text(crate::ip::word(crate::ip::parse(v.as_str().unwrap_or(&v.to_string())).map_err(EsError::alone)?)),
            Some(f) if f.kind() == Kind::Keyword => plain(),
            None => One::float(number(v).ok_or_else(wrong)?),
            Some(f) if f.ty == Type::Unsigned => return Err(EsError::unsupported(format!("[missing] in [{}], on an unsigned_long", self.name))),
            Some(f) if f.date().is_some() && !v.is_number() => { let asked = w.body["format"].as_str().map(|s| dates::parse_formats(Some(s))).transpose()?; let (own, _) = f.date().expect("a date"); let formats = asked.as_deref().unwrap_or(own); One::Int(dates::parse_math(v.as_str().ok_or_else(wrong)?, formats, c.now, false).map_err(EsError::alone)?.ms) }
            Some(f) if f.ty == Type::Bool && !v.is_number() => match c.mapping.convert(f, v).map_err(EsError::alone)? { Some(Typed::Int(n)) => One::Int(n), _ => return Err(wrong()) },
            Some(f) => { let n = number(v).ok_or_else(wrong)?; if f.kind() != Kind::Float && n.fract() == 0.0 { One::Int(v.as_i64().unwrap_or(n as i64)) } else { One::float(n) } }
        }))))
    }
    /// How to write the field's values: with [format], if the request has one.
    pub fn shown(&self, w: &Wanted, lead: Lead) -> Res<Option<Shown>> {
        let fields = &w.fields;
        let first = fields.iter().zip(self.seen).filter(|(_, s)| **s).map(|(f, _)| f.as_deref()).next().flatten();
        let f = first.or(fields.iter().zip(self.seen).filter_map(|(f, s)| f.as_deref().filter(|_| *s)).next()).or(fields.iter().flatten().next().map(|f| &**f));
        let asked = match self.body.get("format") { None | Some(Value::Null) => None, Some(Value::String(s)) => Some(s), Some(f) => return Err(EsError::parse(format!("bad [format] {f} in [{}]", self.name))) };
        if lead == Lead::First && f.is_some() && first.is_none() {
            // As Elasticsearch does, which takes the format for one of numbers then.
            if asked.is_some() && fields.iter().flatten().any(|f| f.date().is_some()) { return Err(EsError::unsupported(format!("[format] in [{}], whose field isn't in every one of these indexes", self.name))) }
            return asked.map(|s| Ok(Shown::Number(Decimal::parse(s)?))).transpose()
        }
        // Without a field, words are written as they are whatever the request says.
        if w.worked.is_some() && f.is_some_and(|f| f.path.is_empty() && f.kind() == Kind::Keyword) { return Ok(None) }
        let dates_only = ["date_histogram", "auto_date_histogram", "date_range"].contains(&self.kind);
        let zone = self.zone(w.body)?;
        match (f.map(|f| (&f.ty, match &f.ty { Type::Range(Span::Date(own)) => Some((&own[..], false)), _ => f.date() })), asked) {
            (Some((_, Some((own, _)))), None) => Ok(Some(Shown::Date(own.to_vec(), zone))),
            (Some((_, Some(_))), Some(s)) => Ok(Some(Shown::Date(dates::parse_formats(Some(s))?, zone))),
            (None, s) if dates_only => Ok(Some(Shown::Date(dates::plain(dates::parse_formats(s.map(String::as_str))?), zone))),
            (Some((Type::Bool, _)), None) => Ok(Some(Shown::Bool)),
            (Some((Type::Unsigned, _)), _) => Ok(Some(Shown::Plain)),
            (Some(_), Some(_)) if f.is_some_and(|f| f.kind() == Kind::Keyword || f.ty == Type::Bool) => { let f = f.expect("just looked"); Err(EsError::bad(format!("Field [{}] of type [{}] does not support custom formats", f.path, f.type_name())).alone()) }
            (_, Some(s)) => Ok(Some(Shown::Number(Decimal::parse(s)?))),
            _ => Ok(None),
        }
    }
    pub fn zone(&self, body: &Value) -> Res<Option<Arc<Zone>>> {
        match body.get("time_zone") {
            None | Some(Value::Null) => Ok(None),
            // A number is a whole number of hours.
            Some(z) => { let name = z.as_i64().map(|h| format!("{h:+}")).or_else(|| z.as_str().map(str::to_string)).unwrap_or_else(|| z.to_string()); Zone::named(&name).map(Some).ok_or_else(|| EsError::parse(format!("[{}] failed to parse field [time_zone]: Unknown time-zone ID: {name}", self.kind))) }
        }
    }
    /// The values of the field in every segment of every index.
    pub fn columns(&self, w: &Wanted) -> Res<Vec<Vals>> { self.columns_in(w, self.level.path()) }
    /// Those of the objects of `path`, together when this is about records.
    pub fn columns_in(&self, w: &Wanted, path: Option<&str>) -> Res<Vec<Vals>> {
        let mut out = vec![];
        if let Some(worked) = &w.worked {
            let cols = self.worked_out(worked, w)?;
            for (missing, span) in self.stand_ins(w)?.iter().zip(&self.over.spans) { for col in &cols[span.clone()] { out.push(or_same(col.clone(), missing)) } }
            return Ok(out)
        }
        for ((i, (ctx, f)), missing) in self.over.ctxs.iter().zip(&w.fields).enumerate().zip(self.stand_ins(w)?) {
            if let Some(f) = f.as_ref().filter(|f| f.made.is_some()) {
                if path.is_some() { return Err(crate::runtime::inside_nested(f)) }
                for (n, (s, reader)) in self.over.spans[i].clone().zip(ctx.searcher.segment_readers()).enumerate() {
                    let docs = &self.docs[s];
                    if docs.len() == 0 { out.push(or_same(Rc::new(Col::Empty), &missing)); continue }
                    let maker = self.over.makers.borrow_mut().entry((f.path.clone(), s)).or_insert_with(|| Rc::new(Records::new(ctx.index, ctx.mapping, ctx.searcher, n as u32, None).maker(f))).clone();
                    out.push(or_same(Rc::new(maker.column(docs.iter(), reader.max_doc())?), &missing));
                }
                continue
            }
            // A field is only there in the objects it's in: not in the record around them, and not in other objects.
            let here = f.as_ref().filter(|f| f.slot.is_some() && f.nested.as_deref() == path);
            let same = if self.of_index(w.body) { Some(One::Text(ctx.index.name.clone())) } else { None };
            let Some(f) = here else {
                for _ in ctx.searcher.segment_readers() { out.push(Vals { col: Rc::new(match same.clone().or(missing.clone()) { Some(one) => Col::Same(one), None => Col::Empty }), missing: None }) }
                continue
            };
            let slot = f.values()?;
            let known = (i, format!("{slot} {}", f.key.as_deref().unwrap_or_default()), self.level.path().map(str::to_string));
            let before = self.over.columns.borrow().get(&known).cloned();
            let cols = match before { Some(c) => c, None => {
                let segments = self.over.spans[i].clone();
                let cols: Vec<Rc<Col>> = ctx.searcher.segment_readers().iter().zip(segments).map(|(seg, s)| crate::ahead::columns(self.docs[s].len(), || {
                    let ff = seg.fast_fields();
                    let starts = match self.level { Level::Records => None, Level::Objects { first, .. } => match ctx.mapping.objects_slot(f).map(|o| ff.column_opt::<i64>(o)).transpose()?.flatten() { Some(o) => Some(starts(&o, &first[s])), None => return Ok(Rc::new(Col::Empty)) } };
                    if let (Type::Range(s), [high]) = (&f.ty, &f.sides[..]) {
                        let both = if *s == Span::Ip { Words::open(seg, f, slot)?.zip(Words::open(seg, f, high)?).map(|(l, h)| Spans::Words(l.within(starts.clone()), h.within(starts))) } else { ff.column_opt::<i64>(slot)?.zip(ff.column_opt::<i64>(high)?).map(|(l, h)| Spans::Numbers(Nums::new(l, starts.clone()), Nums::new(h, starts))) };
                        return Ok(Rc::new(both.map_or(Col::Empty, Col::Spans)))
                    }
                    let scale = Scale { nanos: matches!(f.ty, Type::DateNanos(_)), unsigned: f.ty == Type::Unsigned };
                    Ok(Rc::new(match f.kind() { Kind::Keyword => Words::open(seg, f, slot)?.map_or(Col::Empty, |w| Col::Text(w.within(starts))), Kind::Float => floats(seg, slot, &f.ty)?.map_or(Col::Empty, |c| Col::Float(Nums::new(c, starts))), _ => ff.column_opt::<i64>(slot)?.map_or(Col::Empty, |c| Col::Int(Nums::new(c, starts), scale)) }))
                })).collect::<Res<_>>()?;
                self.over.columns.borrow_mut().insert(known, cols.clone());
                cols
            } };
            for col in cols { out.push(or_same(col, &missing)) }
        }
        Ok(out)
    }
    /// Every number these records have, in order of the records.
    pub fn numbers(&self, body: &'a Value) -> Res<(Vec<f64>, Wanted<'a>)> {
        let w = self.number_fields(body)?;
        let mut all = Vec::with_capacity(len(self.docs) as usize);
        for (col, docs) in self.columns(&w)?.iter().zip(self.docs) { col.each_f64(docs, |_, v| all.push(v)) }
        Ok((all, w))
    }
}

fn or_same(col: Rc<Col>, missing: &Option<One>) -> Vals { match (&*col, missing) { (Col::Empty, Some(m)) => Vals { col: Rc::new(Col::Same(m.clone())), missing: None }, _ => Vals { col, missing: missing.clone() } } }

/// These records as objects of a nested field, or the other way around.
pub fn objects_of(docs: &Matches, first: &[Rc<Vec<u32>>]) -> Matches {
    docs.iter().zip(first).map(|(docs, first)| { let mut out = Docs::new(*first.last().unwrap_or(&0)); for d in docs { for o in first[d as usize]..first[d as usize + 1] { out.push(o) } } out }).collect()
}
pub fn records_of(objects: &Matches, first: &[Rc<Vec<u32>>]) -> Matches {
    objects.iter().zip(first).map(|(objects, first)| {
        let (mut out, mut d) = (Docs::new(first.len().saturating_sub(1) as u32), 0);
        for o in objects { d = record_of(first, o, d); out.push(d) }
        out
    }).collect()
}
/// The record an object is in, given one that's no later.
pub fn record_of(first: &[u32], object: u32, from: u32) -> u32 {
    // Usually it's close by.
    let (mut low, mut step) = (from as usize + 1, 1);
    let mut high = low + 1;
    while high < first.len() && first[high - 1] <= object { low = high; high = (high + step).min(first.len()); step *= 2 }
    (low + first[low..high.min(first.len())].partition_point(|f| *f <= object) - 1) as u32
}
