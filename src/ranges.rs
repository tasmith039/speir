//! Fields that hold ranges, such as `integer_range`: from when until when, or from what until what. Both ends are kept,
//! the lowest and highest value that's in the range, in two columns.
use crate::dates::{self, Format};
use crate::error::{EsError, Res};
use crate::ip;
use crate::look::{Look, See};
use crate::mapping::{FieldDef, Mapping, Precision, Type, Typed, plain_text};
use serde_json::{Value, json};
use tantivy::columnar::{Column, StrColumn, TermOrdHit};
use tantivy::{DocId, SegmentReader};

#[derive(Clone, Debug, PartialEq)]
pub enum Span { Int { name: &'static str, min: i64, max: i64 }, Float { single: bool }, Date(Vec<Format>), Ip }

/// One end, as a number in the order of what it stands for.
pub type End = u128;
fn number(n: i64) -> End { End::from(n as u64 ^ (1 << 63)) }
pub fn whole(e: End) -> i64 { (e as u64 ^ (1 << 63)) as i64 }
fn float(v: f64) -> End { let b = v.to_bits() as i64; number(b ^ ((b >> 63) as u64 >> 1) as i64) }
pub fn float_of(e: End) -> f64 { let n = whole(e); f64::from_bits((n ^ ((n >> 63) as u64 >> 1) as i64) as u64) }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relation { Intersects, Within, Contains }
impl Relation {
    pub fn named(s: &str) -> Res<Relation> {
        match s.to_lowercase().as_str() { "intersects" => Ok(Relation::Intersects), "within" => Ok(Relation::Within), "contains" => Ok(Relation::Contains), "disjoint" => Err(EsError::bad(format!("[range] query does not support relation [{s}]"))), _ => Err(EsError::bad(format!("{s} is not a valid relation"))) }
    }
}

impl Span {
    pub fn named(ty: &str) -> Option<Span> {
        Some(match ty {
            "integer_range" => Span::Int { name: "integer_range", min: i64::from(i32::MIN), max: i64::from(i32::MAX) }, "long_range" => Span::Int { name: "long_range", min: i64::MIN, max: i64::MAX },
            "float_range" => Span::Float { single: true }, "double_range" => Span::Float { single: false }, "date_range" => Span::Date(dates::default_formats()), "ip_range" => Span::Ip,
            _ => return None,
        })
    }
    pub fn name(&self) -> &'static str { match self { Span::Int { name, .. } => name, Span::Float { single: true } => "float_range", Span::Float { .. } => "double_range", Span::Date(_) => "date_range", Span::Ip => "ip_range" } }
    /// The lowest and highest there is, which an open end stands for.
    pub fn all(&self) -> (End, End) {
        match self { Span::Int { min, max, .. } => (number(*min), number(*max)), Span::Float { .. } => (float(f64::NEG_INFINITY), float(f64::INFINITY)), Span::Date(_) => (number(i64::MIN), number(i64::MAX)), Span::Ip => (0, u128::MAX) }
    }
    /// The next one, up or down. After the last one comes the first, as in Elasticsearch.
    fn next(&self, e: End, up: bool) -> End {
        match self {
            Span::Float { single: true } => { let v = float_of(e) as f32; float(f64::from(if up { v.next_up() } else { v.next_down() })) }
            Span::Float { .. } => { let v = float_of(e); float(if up { v.next_up() } else { v.next_down() }) }
            Span::Ip => if up { e.wrapping_add(1) } else { e.wrapping_sub(1) },
            _ => { let (low, high) = self.all(); if up { if e == high { low } else { e + 1 } } else if e == low { high } else { e - 1 } }
        }
    }
    /// An end as text, for messages.
    fn text(&self, e: End) -> String { match self { Span::Float { single: true } => crate::numbers::java_single(float_of(e) as f32), Span::Float { .. } => crate::numbers::java_number(float_of(e)), Span::Ip => ip::show(e), _ => whole(e).to_string() } }
    /// An end as a response has it.
    fn show(&self, e: End, format: Option<&[Format]>) -> Value {
        match self { Span::Float { single: true } => crate::fields::single(float_of(e) as f32), Span::Float { .. } => json!(float_of(e)), Span::Ip => json!(ip::show(e)), Span::Date(own) => json!(dates::show(whole(e), 0, format.unwrap_or(own))), _ => json!(whole(e)) }
    }
    /// A range as `docvalue_fields` has it.
    pub fn shown(&self, r: (End, End), format: Option<&[Format]>) -> Value {
        let (low, high) = self.all();
        json!({"gte": if r.0 == low { Value::Null } else { self.show(r.0, format) }, "lte": if r.1 == high { Value::Null } else { self.show(r.1, format) }})
    }
    pub fn typed(&self, e: End) -> Typed { if let Span::Ip = self { Typed::Str(ip::word(e)) } else { Typed::Int(whole(e)) } }

    /// The value of one end in a record. With `up`, a date that stands for a while, such as a day, is the end of it.
    fn end(&self, m: &Mapping, def: &FieldDef, v: &Value, up: bool) -> Res<End> {
        let as_type = |ty: Type| m.convert(&def.with(ty), v);
        let text = || plain_text(v).ok_or_else(|| EsError::doc(format!("failed to parse field [{}] of type [{}]: not a value: {v}", def.path, self.name())));
        Ok(match self {
            Span::Int { min, max, .. } => match as_type(Type::Int { name: self.name(), min: *min, max: *max })? { Some(Typed::Int(n)) => number(n), _ => unreachable!("a number is one") },
            Span::Float { single } => match as_type(Type::Float(if *single { Precision::Single } else { Precision::Double }))? { Some(Typed::Float(n)) => float(n), _ => unreachable!("a number is one") },
            Span::Date(formats) => {
                let s = text()?;
                if s.starts_with("now") { return Err(EsError::new(400, "parse_exception", "could not read the current timestamp")) }
                number(dates::parse_math(&s, formats, 0, up).map_err(|e| EsError::new(400, "parse_exception", e.reason))?.ms)
            }
            Span::Ip => ip::parse(&text()?).map_err(|e| EsError::doc(format!("failed to parse field [{}] of type [ip_range]: {}", def.path, e.reason)))?,
        })
    }
    /// Both ends of a range that isn't empty.
    fn ends(&self, low: Option<End>, high: Option<End>, open: (bool, bool)) -> Result<(End, End), String> {
        let all = self.all();
        let (low, high) = (low.unwrap_or(all.0), high.unwrap_or(all.1));
        let (low, high) = (if open.0 { self.next(low, true) } else { low }, if open.1 { self.next(high, false) } else { high });
        if low <= high { return Ok((low, high)) }
        Err(if let Span::Ip = self { "min value cannot be greater than max value for InetAddressRange field".into() } else { format!("min value ({}) is greater than max value ({})", self.text(low), self.text(high)) })
    }
    /// A range in a record. `None` for null.
    pub fn read(&self, m: &Mapping, def: &FieldDef, v: &Value) -> Res<Option<(End, End)>> {
        let wrong = |why: String| EsError::doc(format!("failed to parse field [{}] of type [{}]: {why}", def.path, self.name()));
        let o = match (v, self) {
            (Value::Null, _) => return Ok(None),
            (Value::Object(o), _) => o,
            (Value::String(s), Span::Ip) => return ip::network(s).map(Some).map_err(|e| wrong(e.reason)),
            _ => return Err(EsError::doc(format!("error parsing field [{}], expected an object but got {}", def.path, def.path.rsplit('.').next().unwrap_or_default()))),
        };
        let (mut low, mut high, mut open) = (None, None, (false, false));
        for (k, v) in o {
            let end = || if v.is_null() { Ok(None) } else { self.end(m, def, v, matches!(k.as_str(), "gt" | "lte")).map(Some) };
            match k.as_str() {
                "gte" | "gt" => { open.0 = k == "gt"; if let Some(e) = end()? { low = Some(e) } }
                "lte" | "lt" => { open.1 = k == "lt"; if let Some(e) = end()? { high = Some(e) } }
                _ => return Err(EsError::doc(format!("error parsing field [{}], with unknown parameter [{k}]", def.path))),
            }
        }
        self.ends(low, high, open).map(Some).map_err(wrong)
    }
    /// A range in a record as `fields` shows it: with the ends that it was given. `Err` when one of them is null, which
    /// Elasticsearch counts as a value that was left out of the index.
    pub fn as_given(&self, m: &Mapping, def: &FieldDef, v: &Value, format: Option<&[Format]>) -> Result<Value, ()> {
        let Value::Object(o) = v else { return Ok(v.clone()) };
        o.iter().map(|(k, v)| if v.is_null() { Err(()) } else { Ok((k.clone(), self.show(self.end(m, def, v, false).map_err(|_| ())?, format))) }).collect::<Result<_, _>>().map(Value::Object)
    }

    /// An end in a query, except for dates.
    pub fn asked(&self, v: &Value) -> Res<End> {
        let text = || plain_text(v).filter(|_| !v.is_boolean()).ok_or_else(|| crate::query::cant(format!("{v} isn't a value")));
        let parsed = || -> Res<f64> { let s = text()?; s.trim().parse::<f64>().ok().filter(|n| !n.is_nan()).ok_or_else(|| crate::query::cant(format!("For input string: \"{s}\""))) };
        Ok(match self {
            Span::Int { min, max, name } => {
                let exact = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
                let n = match exact { Some(n) => Some(n), None => { let f = parsed()?; if f.fract() != 0.0 { return Err(crate::query::cant(format!("Value [{}] has a decimal part", text()?))) } (f >= i64::MIN as f64 && f < i64::MAX as f64).then_some(f as i64) } };
                number(n.filter(|n| n >= min && n <= max).ok_or_else(|| crate::query::cant(format!("Value [{}] is out of range for a{}", v.as_str().map_or_else(|| v.to_string(), str::to_string), if *name == "long_range" { " long" } else { "n integer" })))?)
            }
            Span::Float { single } => {
                let n = parsed()?;
                let n = if *single { f64::from(n as f32) } else { n };
                if !n.is_finite() { return Err(crate::query::cant(format!("[{}] supports only finite values, but got [{}]", if *single { "float" } else { "double" }, crate::numbers::java_number(n)))) }
                float(n)
            }
            Span::Ip => ip::parse(&text()?).map_err(|e| crate::query::cant(e.reason))?,
            Span::Date(_) => unreachable!("dates need to know what time it is"),
        })
    }
    pub fn instant(ms: i64) -> End { number(ms) }
    /// What a query with these ends asks of the lowest and the highest value of a range. `None` when nothing is in it.
    pub fn wanted(&self, low: Option<End>, high: Option<End>, open: (bool, bool), how: Relation) -> Res<Option<Wanted>> {
        if let (Some(l), Some(h)) = (low, high) && l > h { return Err(crate::query::cant(format!("Range query `from` value ({}) is greater than `to` value ({})", self.text(l), self.text(h)))) }
        let Ok((from, to)) = self.ends(low, high, open) else { return Ok(None) };
        let (least, most) = self.all();
        Ok(Some(match how { Relation::Intersects => Wanted { low: (least, to), high: (from, most) }, Relation::Within => Wanted { low: (from, most), high: (least, to) }, Relation::Contains => Wanted { low: (least, from), high: (to, most) } }))
    }
}

/// Between what a range's lowest value has to be, and its highest one.
#[derive(Clone, Copy, Debug)]
pub struct Wanted { pub low: (End, End), pub high: (End, End) }

/// Looks for one range that has both ends right.
#[derive(Clone, Debug)]
pub struct Spanning { pub low: String, pub high: String, pub words: bool, pub wanted: Wanted }
enum Ends { Numbers(Column<i64>, Column<i64>, [(i64, i64); 2]), Words(StrColumn, StrColumn, [(u64, u64); 2]) }
impl Look for Spanning {
    fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        let fast = r.fast_fields();
        let Wanted { low, high } = self.wanted;
        if !self.words {
            let both = |e: (End, End)| (whole(e.0), whole(e.1));
            return Ok(match (fast.column_opt(&self.low)?, fast.column_opt(&self.high)?) { (Some(l), Some(h)) => Some(Box::new(Ends::Numbers(l, h, [both(low), both(high)]))), _ => None })
        }
        let (Some(l), Some(h)) = (fast.str(&self.low)?, fast.str(&self.high)?) else { return Ok(None) };
        // Words by their numbers: the first one that's in, and the first one after the last.
        let at = |c: &StrColumn, e: (End, End)| -> tantivy::Result<(u64, u64)> {
            let find = |e: End| c.dictionary().term_ord_or_next(ip::word(e));
            Ok((match find(e.0)? { TermOrdHit::Exact(o) | TermOrdHit::Next(o) => o }, match find(e.1)? { TermOrdHit::Exact(o) => o + 1, TermOrdHit::Next(o) => o }))
        };
        let ends = [at(&l, low)?, at(&h, high)?];
        Ok(Some(Box::new(Ends::Words(l, h, ends))))
    }
}
impl See for Ends {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        fn any<T>(l: impl Iterator<Item = T>, h: impl Iterator<Item = T>, mine: &dyn Fn(usize) -> bool, is: impl Fn(T, T) -> bool) -> Option<f64> { l.zip(h).enumerate().any(|(i, (l, h))| is(l, h) && mine(i)).then_some(1.0) }
        match self {
            Ends::Numbers(l, h, [a, b]) => any(l.values_for_doc(doc), h.values_for_doc(doc), mine, |l, h| l >= a.0 && l <= a.1 && h >= b.0 && h <= b.1),
            Ends::Words(l, h, [a, b]) => any(l.term_ords(doc), h.term_ords(doc), mine, |l, h| l >= a.0 && l < a.1 && h >= b.0 && h < b.1),
        }
    }
}
