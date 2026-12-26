//! Runtime fields: those that aren't in the index. A script gives their values, or else they're read from the record as it
//! was sent, each time that something asks for them.
use crate::aggs::{As, Col, Making as Column};
use crate::columns::{f64_key, i64_key};
use crate::dates;
use crate::error::{EsError, Res, token};
use crate::fields::{values_at, whole_values_at};
use crate::geo::{self, Point};
use crate::index::Index;
use crate::late::{Check, Late, Ready, Tell, When};
use crate::mapping::{FieldDef, Mapping, Precision, Type, Typed, plain_text};
use crate::numbers::java_number;
use crate::painless::{Obj, Order, V};
use crate::query::{Ctx, Q, all, cant, constant};
use crate::score::Failed;
use crate::scripts::records::Records;
use crate::scripts::{Context, Mine, Runner, Said, Script, forgivable};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Bound;
use std::rc::Rc;
use std::sync::Arc;
use tantivy::query::EnableScoring;
use tantivy::{DocId, Score, Searcher, SegmentReader, Term};
use tantivy_fst::{Automaton, Regex};

/// How the values of a runtime field are made. Without a script, they're in the record.
#[derive(Clone, Debug)]
pub struct Made {
    script: Option<Script>,
    /// Whether a mistake in the script only means that there are no more values.
    lenient: bool,
    /// For a part of a composite field, which one.
    part: Option<String>,
    pub meta: Option<Value>,
    /// For a mapped field, whether a record is saved without a value when the script fails.
    pub forgives: bool,
}

/// The types of mapped fields that a script can fill in.
pub const FILLED: [&str; 7] = ["boolean", "date", "double", "geo_point", "ip", "keyword", "long"];
/// The script of a mapped field, checked and in the form that Elasticsearch shows it.
pub fn script_of(path: &str, v: &Value) -> Res<Option<Value>> {
    if v.is_null() { return Ok(None) }
    if v.get("id").is_some() { return Err(EsError::mapping(format!("Failed to parse mapping: stored scripts are not supported on field [{path}]"))) }
    let shown = shown(path, &json!({"script": v})).map_err(|e| EsError::mapping(format!("Failed to parse mapping: {}", e.reason)))?;
    Ok(Some(shown["script"].clone()))
}
/// How the script of a mapped field fills it in.
pub fn filling(ty: &str, def: &Value) -> Res<Made> {
    let ty = FILLED.into_iter().find(|t| *t == ty).expect("others can't have a script");
    let script = Script::parse(&def["script"], Context::Emit(ty)).map_err(|e| EsError::mapping(format!("Failed to parse mapping: {}", e.reason)).with(json!({"caused_by": e.body()})))?;
    Ok(Made { script: Some(script), lenient: false, part: None, meta: None, forgives: def["on_script_error"] == "continue" })
}

const TYPES: [&str; 8] = ["boolean", "composite", "date", "double", "geo_point", "ip", "keyword", "long"];

/// The runtime fields of a mapping, or of a request, in the form that Elasticsearch shows them. In a mapping, `null` takes one away.
pub fn definitions(all: &Map<String, Value>, request: bool) -> Res<Map<String, Value>> {
    let mut out = Map::new();
    for (name, def) in all {
        if !def.is_null() { read(name, def)?; out.insert(name.clone(), shown(name, def)?); continue }
        if request { return Err(EsError::mapping(format!("Runtime field [{name}] was set to null but its removal is not supported in this context"))) }
        out.insert(name.clone(), Value::Null);
    }
    Ok(out)
}
/// The same as fields, by name. Those that stay as they were aren't read again.
pub fn fields(all: &Value, before: (&Value, &BTreeMap<String, Arc<FieldDef>>)) -> Res<BTreeMap<String, Arc<FieldDef>>> {
    let mut out = BTreeMap::new();
    for (name, def) in all.as_object().into_iter().flatten() {
        let same = before.0.get(name) == Some(def);
        let own = |n: &&String| *n == name || def["type"] == "composite" && n.strip_prefix(name.as_str()).is_some_and(|n| n.starts_with('.'));
        let parts: Vec<Arc<FieldDef>> = if same { before.1.iter().filter(|(n, _)| own(n)).map(|(_, f)| f.clone()).collect() } else { read(name, def)?.into_iter().map(Arc::new).collect() };
        for f in parts { let path = f.path.clone(); if out.insert(path.clone(), f).is_some() && !same { return Err(EsError::bad(format!("Found two runtime fields with same name [{path}]"))) } }
    }
    Ok(out)
}

fn java_class(v: &Value) -> &'static str { match v { Value::String(_) => "java.lang.String", Value::Array(_) => "java.util.ArrayList", Value::Bool(_) => "java.lang.Boolean", Value::Number(n) if n.is_f64() => "java.lang.Double", Value::Number(n) if n.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => "java.lang.Integer", _ => "java.lang.Long" } }
fn type_of<'d>(name: &str, def: &'d Value) -> Res<&'d str> {
    let o = def.as_object().ok_or_else(|| EsError::mapping(format!("Expected map for runtime field [{name}] definition but got a {}", java_class(def))))?;
    let ty = o.get("type").filter(|t| !t.is_null()).ok_or_else(|| EsError::mapping(format!("No type specified for runtime field [{name}]")))?;
    if ty == "geo_shape" || ty == "lookup" { return Err(EsError::unsupported(format!("runtime fields of type [{}], as [{name}] is", ty.as_str().unwrap_or_default()))) }
    ty.as_str().filter(|t| TYPES.contains(t)).ok_or_else(|| EsError::mapping(format!("The mapper type [{}] declared on runtime field [{name}] does not exist. It might have been created within a future version or requires a plugin to be installed. Check the documentation.", plain_text(ty).unwrap_or_else(|| ty.to_string()))))
}
fn known(name: &str, ty: &str, o: &Map<String, Value>, more: &[&str]) -> Res<()> {
    let own: &[&str] = match ty { "date" => &["format", "locale"], "composite" => &["fields"], _ => &[] };
    match o.keys().find(|k| !["type", "meta"].contains(&k.as_str()) && !more.contains(&k.as_str()) && !own.contains(&k.as_str())) { Some(k) => Err(EsError::mapping(format!("unknown parameter [{k}] on runtime field [{name}] of type [{ty}]"))), None => Ok(()) }
}

/// What a definition says, checked: a field, or for a composite one all its parts.
fn read(name: &str, def: &Value) -> Res<Vec<FieldDef>> {
    let ty = type_of(name, def)?;
    let o = def.as_object().expect("it has a type");
    known(name, ty, o, &["script", "on_script_error"])?;
    let script = match o.get("script") {
        None => None,
        Some(Value::Null) => return Err(EsError::mapping(format!("[script] on runtime field [{name}] of type [{ty}] must not have a [null] value"))),
        Some(s @ (Value::String(_) | Value::Object(_))) => {
            if let Some(k) = s.as_object().and_then(|o| o.keys().find(|k| !["source", "id", "lang", "params", "options"].contains(&k.as_str()))) { return Err(EsError::new(400, "parse_exception", format!("Unsupported field [{k}]"))) }
            if s.get("id").is_some() { return Err(EsError::bad(format!("stored scripts are not supported for runtime field [{name}]"))) }
            Some(Script::parse(s, Context::Emit(TYPES.into_iter().find(|t| *t == ty).expect("just checked")))?)
        }
        Some(_) => return Err(EsError::bad("Script value should be a String or a Map")),
    };
    let lenient = match o.get("on_script_error") {
        None => false,
        Some(v) if v == "fail" || v == "continue" => { if script.is_none() { return Err(EsError::bad("Field [on_script_error] requires field [script] to be configured")) } v == "continue" }
        Some(v) => return Err(EsError::mapping(format!("Unknown value [{}] for field [on_script_error] - accepted values are [fail, continue]", plain_text(v).unwrap_or_else(|| v.to_string())))),
    };
    if ty != "composite" { return Ok(vec![one(name, ty, o, Made { script, lenient, part: None, meta: meta(name, o)?, forgives: false })?]) }
    if script.is_none() { return Err(EsError::bad(format!("composite runtime field [{name}] must declare a [script]"))) }
    let parts = o.get("fields").and_then(Value::as_object).filter(|p| !p.is_empty()).ok_or_else(|| EsError::bad(format!("composite runtime field [{name}] must declare its [fields]")))?;
    parts.iter().map(|(part, def)| {
        let ty = type_of(part, def)?;
        if ty == "composite" { return Err(EsError::bad(format!("composite runtime field [{part}] must declare a [script]"))) }
        let o = def.as_object().expect("it has a type");
        if o.contains_key("script") { return Err(EsError::bad(format!("Cannot use [script] parameter on sub-field [{part}] of composite field [{name}]"))) }
        if o.contains_key("on_script_error") { return Err(EsError::bad("Field [on_script_error] requires field [script] to be configured")) }
        known(name, ty, o, &[])?;
        one(&format!("{name}.{part}"), ty, o, Made { script: script.clone(), lenient, part: Some(part.clone()), meta: meta(part, o)?, forgives: false })
    }).collect()
}
fn meta(name: &str, o: &Map<String, Value>) -> Res<Option<Value>> {
    match o.get("meta") { None => Ok(None), Some(m) if m.is_object() => Ok(Some(m.clone())), Some(m) => Err(EsError::mapping(format!("[meta] must be an object, got {}[{}] for field [{name}]", java_class(m).rsplit('.').next().unwrap_or_default(), plain_text(m).unwrap_or_else(|| m.to_string())))) }
}
fn one(path: &str, ty: &str, o: &Map<String, Value>, made: Made) -> Res<FieldDef> {
    let ty = match ty {
        "boolean" => Type::Bool,
        "date" => Type::Date(dates::parse_formats(match o.get("format") { None => None, Some(f) => Some(f.as_str().ok_or_else(|| EsError::mapping(format!("[format] on runtime field [{path}] must be text")))?) })?),
        "double" => Type::Float(Precision::Double),
        "geo_point" => Type::Point { height: true },
        "ip" => Type::Ip,
        "keyword" => words(),
        _ => Type::Int { name: "long", min: i64::MIN, max: i64::MAX },
    };
    if let Some(l) = o.get("locale") && !["", "ROOT", "en", "en_US", "en-US"].iter().any(|k| l == *k) { return Err(EsError::unsupported(format!("[locale: {l}] on the runtime field [{path}]"))) }
    Ok(FieldDef::made(path, ty, made))
}
fn words() -> Type { Type::Keyword { ignore_above: usize::MAX, normalizer: None, wildcard: false } }
/// The definition as Elasticsearch shows it.
fn shown(name: &str, def: &Value) -> Res<Value> {
    let mut out = Map::new();
    for (k, v) in def.as_object().into_iter().flatten() {
        match k.as_str() {
            "script" => { let said = Said::parse(v)?; let mut s = json!({"source": said.source, "lang": said.lang}); if said.params != json!({}) { s["params"] = said.params } out.insert(k.clone(), s); }
            "on_script_error" if v == "fail" => {}
            "meta" if v == &json!({}) => {}
            "fields" => { let mut parts = Map::new(); for (n, d) in v.as_object().into_iter().flatten() { parts.insert(n.clone(), shown(&format!("{name}.{n}"), d)?); } out.insert(k.clone(), Value::Object(parts)); }
            _ => { out.insert(k.clone(), v.clone()); }
        }
    }
    Ok(Value::Object(out))
}

/// The values that a record has for a runtime field, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Got { Words(Vec<String>), Ints(Vec<i64>), Floats(Vec<f64>) }
impl Got {
    /// Numbers the way that they're sorted.
    pub fn keys(&self) -> Vec<u64> { match self { Got::Words(_) => vec![], Got::Ints(n) => n.iter().map(|n| i64_key(*n)).collect(), Got::Floats(f) => f.iter().map(|f| f64_key(*f)).collect() } }
}
enum One { Word(String), Int(i64), Float(f64), Place(Point) }

/// What makes the values of a runtime field for the records of one segment.
pub struct Maker { f: Arc<FieldDef>, records: Rc<Records>, runner: Option<Runner> }
impl Maker {
    pub fn new(f: &Arc<FieldDef>, records: Rc<Records>) -> Maker {
        let made = how(f);
        Maker { runner: made.script.as_ref().map(|s| Runner::emitting(s, records.clone(), &f.path)), f: f.clone(), records }
    }
    pub fn field(&self) -> &Arc<FieldDef> { &self.f }

    /// In the order that they came in.
    fn given(&self, doc: DocId) -> Res<Vec<One>> {
        let made = how(&self.f);
        let mut out = vec![];
        let Some(runner) = &self.runner else {
            self.records.go(doc, 0);
            let source = self.records.source.json().map_err(|t| EsError::internal(t.why))?;
            let mut found = vec![];
            if let Type::Point { .. } = self.f.ty { whole_values_at(&source, &self.f.path, &mut found) } else { values_at(&source, &self.f.path, &mut found) }
            for v in found { self.taken(v, &mut out) }
            return Ok(out)
        };
        let ran = runner.at(doc, 0.0, &[]);
        let emitted = runner.emitted();
        if let Err(e) = ran && !(made.lenient && forgivable(&e)) { return Err(e) }
        for v in emitted {
            match &made.part {
                Some(part) => for v in part_of(&v, part) { match (&self.f.ty, &v) { (_, V::Null) => {} (Type::Keyword { .. }, v) => out.push(One::Word(v.to_string())), (_, v) => if let Ok(v) = v.json() { self.taken(&v, &mut out) } } },
                None => out.push(match (&self.f.ty, &v) {
                    (Type::Keyword { .. }, v) => One::Word(v.to_string()),
                    (Type::Ip, v) => One::Word(crate::ip::word(crate::ip::parse(&v.to_string())?)),
                    (Type::Bool, V::Bool(b)) => One::Int(i64::from(*b)),
                    (Type::Float(_), v) => One::Float(v.double().map_err(|t| EsError::bad(t.why))?),
                    (_, V::Obj(o)) if let Obj::Point(p) = &**o => One::Place(*p),
                    (_, v) => One::Int(v.long().map_err(|t| EsError::bad(t.why))?),
                }),
            }
        }
        Ok(out)
    }
    /// A value from a record, or for a part of a composite field. One that doesn't fit is left out.
    fn taken(&self, v: &Value, out: &mut Vec<One>) {
        if v.is_null() { return }
        let text = || plain(v);
        let one = match &self.f.ty {
            Type::Keyword { .. } => text().map(One::Word),
            Type::Bool => match v { Value::Bool(b) => Some(One::Int(i64::from(*b))), v if v == "true" || v == "false" => Some(One::Int(i64::from(v == "true"))), _ => None },
            Type::Ip => v.as_str().and_then(|s| crate::ip::parse(s).ok()).map(|a| One::Word(crate::ip::word(a))),
            Type::Float(_) => match v { Value::Number(n) => n.as_f64(), Value::String(s) => geo::java_double(s), _ => None }.map(One::Float),
            Type::Date(formats) => if v.is_string() || v.is_number() { text().and_then(|s| dates::parse(&s, formats)).map(|m| One::Int(m.ms)) } else { None },
            Type::Point { .. } => { out.extend(geo::points(v, true).into_iter().filter_map(|p| p.ok().flatten()).map(One::Place)); None }
            _ => whole(v).map(One::Int),
        };
        out.extend(one);
    }
    /// The values the way a column has them.
    pub fn of(&self, doc: DocId) -> Res<Got> {
        let all = self.given(doc)?;
        Ok(match self.f.ty {
            Type::Keyword { .. } | Type::Ip => { let mut w: Vec<String> = all.into_iter().filter_map(|o| if let One::Word(w) = o { Some(w) } else { None }).collect(); w.sort_unstable(); Got::Words(w) }
            Type::Float(_) => { let mut f: Vec<f64> = all.into_iter().filter_map(|o| if let One::Float(f) = o { Some(f) } else { None }).collect(); f.sort_by(f64::total_cmp); Got::Floats(f) }
            _ => {
                let mut n = vec![];
                for o in all { match o { One::Int(i) => n.push(i), One::Place(p) => { off_the_map(p)?; n.push(p.code()) } _ => {} } }
                n.sort_unstable();
                Got::Ints(n)
            }
        })
    }
    /// A column of what these records have, which come in order. The segment has `size` of them.
    pub fn column(&self, docs: impl Iterator<Item = DocId>, size: u32) -> Res<Col> {
        let mut col = Column::new(match self.f.ty { Type::Keyword { .. } | Type::Ip => As::Text, Type::Float(_) => As::Fraction, _ => As::Whole });
        for d in docs { match self.of(d)? { Got::Words(w) => for w in w { col.text(d, &w) }, Got::Ints(n) => for n in n { col.whole(d, n) }, Got::Floats(f) => for f in f { col.fraction(d, f) } } }
        col.done(size)
    }
    /// What the script of a mapped field gives for a record that's being saved, the way it's kept. And what went wrong.
    pub fn filled(&self) -> (Vec<Typed>, Option<Unfilled>) {
        let all = match self.given(0) { Ok(all) => all, Err(why) => return (vec![], Some(Unfilled { forgivable: forgivable(&why), why })) };
        let mut out = vec![];
        for o in all {
            out.push(match o {
                One::Word(w) => Typed::Str(w), One::Int(n) => Typed::Int(n),
                One::Float(f) if !f.is_finite() => return (out, Some(Unfilled { why: EsError::unsupported(format!("[{}] from the script of a mapped field", java_number(f))), forgivable: false })),
                One::Float(f) => Typed::Float(f),
                One::Place(p) => { if let Err(why) = off_the_map(p) { return (out, Some(Unfilled { why, forgivable: true })) } Typed::Int(p.code()) }
            });
        }
        (out, None)
    }
    /// What it gives for a record that's shown, in the order that it came in. Nothing if it fails.
    pub fn told(&self, doc: DocId) -> Res<Vec<Told>> {
        let mut all = match self.given(doc) { Err(e) if forgivable(&e) => vec![], all => all? };
        if self.f.ty == Type::Bool { all.sort_by_key(|o| matches!(o, One::Int(1))) }
        Ok(all.into_iter().map(|o| match o { One::Word(w) => Told::Is(Typed::Str(w)), One::Int(n) => Told::Is(Typed::Int(n)), One::Float(f) => Told::Is(Typed::Float(f)), One::Place(p) => Told::At(p) }).collect())
    }
    /// The places it gives, as they came.
    pub fn places(&self, doc: DocId) -> Res<Vec<Point>> { Ok(self.given(doc)?.into_iter().filter_map(|o| if let One::Place(p) = o { Some(p) } else { None }).collect()) }
}
fn how(f: &FieldDef) -> &Made { f.made.as_ref().or(f.filled.as_ref()).expect("a script gives its values, or it's a runtime field") }
/// Why there's no value for a record that's being saved, and whether Elasticsearch would forgive that.
#[derive(Clone)]
pub struct Unfilled { pub why: EsError, pub forgivable: bool }
/// A value that a script gave. A place isn't rounded yet.
pub enum Told { Is(Typed), At(Point) }
fn off_the_map(p: Point) -> Res<()> {
    for (what, v, most) in [("latitude", p.lat, 90.0), ("longitude", p.lon, 180.0)] { if !(v.abs() <= most) { return Err(EsError::bad(format!("invalid {what} {}; must be between -{most:?} and {most:?}", java_number(v))).alone()) } }
    Ok(())
}
/// What a composite field gave for one of its parts: `emit(name, value)`, or `emit(map)`.
fn part_of(v: &V, part: &str) -> Vec<V> {
    match v {
        V::List(l) => { let l = l.all.borrow(); if l.first().is_some_and(|n| n.to_string() == part) { l.get(1).cloned().into_iter().collect() } else { vec![] } }
        V::Map(m) => m.pairs().into_iter().filter(|(k, _)| k.to_string() == part).map(|(_, v)| v).collect(),
        _ => vec![],
    }
}
/// A value as text, the way Java writes it.
fn plain(v: &Value) -> Option<String> { if v.is_object() || v.is_array() || v.is_null() { None } else { Some(V::of(v, Order::Linked).to_string()) } }
/// A value as a whole number. What's behind the point goes, and one that's too large doesn't count.
fn whole(v: &Value) -> Option<i64> {
    let cut = |f: f64| (f >= -9_223_372_036_854_775_808.0 && f < 9_223_372_036_854_775_808.0).then_some(f as i64);
    match v {
        Value::Number(n) => n.as_i64().or_else(|| if n.is_u64() { None } else { cut(n.as_f64()?) }),
        Value::String(s) => s.parse().ok().or_else(|| { if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)) { return None } if s.bytes().any(|b| b".eE".contains(&b)) { cut(s.parse().ok()?) } else { None } }),
        _ => None,
    }
}

/// What a query wants of a runtime field.
#[derive(Clone)]
pub enum Is {
    Any,
    Words(BTreeSet<String>), WordsIn(Bound<String>, Bound<String>),
    Ints(BTreeSet<i64>), IntsIn(Bound<i64>, Bound<i64>),
    Floats(Vec<f64>), FloatsIn(Bound<f64>, Bound<f64>),
    /// A test of each word, and what it's called.
    Like(Arc<dyn Fn(&str) -> bool + Send + Sync>, String),
    /// How good each value is. The best one counts.
    Good(Arc<dyn Fn(i64) -> Option<f64> + Send + Sync>, String),
    /// Any of these.
    Some(Vec<Is>),
    /// A test of all the values together.
    Together(Arc<dyn Fn(&[i64]) -> bool + Send + Sync>, String),
}
impl Is {
    /// One of these values, which are all of the same kind.
    fn among(terms: &[Term]) -> Is {
        let first = terms.first().map(|t| t.value());
        if first.as_ref().is_some_and(|v| v.as_str().is_some()) { return Is::Words(terms.iter().filter_map(|t| t.value().as_str().map(str::to_string)).collect()) }
        if first.is_some_and(|v| v.as_f64().is_some()) { Is::Floats(terms.iter().filter_map(|t| t.value().as_f64()).collect()) } else { Is::Ints(terms.iter().filter_map(|t| t.value().as_i64()).collect()) }
    }
    /// Something from one value to another, of which there's one at least.
    pub fn between(low: &Bound<Term>, high: &Bound<Term>) -> Is {
        let some = |b: &Bound<Term>| match b { Bound::Included(t) | Bound::Excluded(t) => Some(t.clone()), Bound::Unbounded => None };
        match some(low).or(some(high)).as_ref().map(|t| t.value()) {
            Some(v) if v.as_str().is_some() => { let w = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_str().unwrap_or_default().to_string()); Is::WordsIn(w(low), w(high)) }
            Some(v) if v.as_f64().is_some() => { let n = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_f64().unwrap_or_default()); Is::FloatsIn(n(low), n(high)) }
            _ => { let n = |b: &Bound<Term>| b.as_ref().map(|t| t.value().as_i64().unwrap_or_default()); Is::IntsIn(n(low), n(high)) }
        }
    }
    /// The words that a regular expression stands for.
    pub fn like(re: &str, query: &str) -> Res<Is> {
        let of = Regex::new(re).map_err(|e| EsError::parse(format!("[{query}] can't use this pattern: {e}")))?;
        Ok(Is::Like(Arc::new(move |w| { let mut s = of.start(); for b in w.bytes() { s = of.accept(&s, b) } of.is_match(&s) }), format!("{query} {re}")))
    }
    fn score(&self, got: &Got) -> Option<f64> {
        use std::ops::RangeBounds;
        let ok = match (self, got) {
            (Is::Any, Got::Words(w)) => !w.is_empty(),
            (Is::Any, Got::Ints(n)) => !n.is_empty(),
            (Is::Any, Got::Floats(f)) => !f.is_empty(),
            (Is::Words(of), Got::Words(w)) => w.iter().any(|w| of.contains(w)),
            (Is::WordsIn(a, b), Got::Words(w)) => w.iter().any(|w| RangeBounds::<String>::contains(&(a.as_ref(), b.as_ref()), w)),
            (Is::Ints(of), Got::Ints(n)) => n.iter().any(|n| of.contains(n)),
            (Is::IntsIn(a, b), Got::Ints(n)) => n.iter().any(|n| (*a, *b).contains(n)),
            (Is::Floats(of), Got::Floats(f)) => f.iter().any(|f| of.contains(f)),
            (Is::FloatsIn(a, b), Got::Floats(f)) => f.iter().any(|f| (*a, *b).contains(f)),
            (Is::Like(is, _), Got::Words(w)) => w.iter().any(|w| is(w)),
            (Is::Good(how, _), Got::Ints(n)) => return n.iter().filter_map(|n| how(*n)).reduce(f64::max),
            (Is::Some(all), got) => return all.iter().filter_map(|i| i.score(got)).reduce(f64::max),
            (Is::Together(is, _), Got::Ints(n)) => !n.is_empty() && is(n),
            _ => false,
        };
        ok.then_some(1.0)
    }
}
impl std::fmt::Debug for Is {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self { Is::Any => write!(f, "any"), Is::Words(w) => write!(f, "{w:?}"), Is::WordsIn(a, b) => write!(f, "{a:?}..{b:?}"), Is::Ints(n) => write!(f, "{n:?}"), Is::IntsIn(a, b) => write!(f, "{a:?}..{b:?}"), Is::Floats(n) => write!(f, "{n:?}"), Is::FloatsIn(a, b) => write!(f, "{a:?}..{b:?}"), Is::Some(all) => write!(f, "{all:?}"), Is::Like(_, w) | Is::Good(_, w) | Is::Together(_, w) => write!(f, "{w}") }
    }
}

/// Where the values of a runtime field are to be made.
#[derive(Clone)]
pub struct Place { pub index: Arc<Index>, pub mapping: Arc<Mapping>, pub searcher: Searcher }
impl std::fmt::Debug for Place { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{}", self.index.name) } }
impl Place {
    pub fn maker(&self, f: &Arc<FieldDef>, reader: &SegmentReader) -> Maker { Records::of(&self.index, &self.mapping, &self.searcher, reader, None).maker(f) }
}

/// The runtime fields of the records that are shown.
pub struct Making<'a> { index: &'a Arc<Index>, mapping: &'a Arc<Mapping>, pub searcher: &'a Searcher, open: RefCell<HashMap<(u32, String), Rc<Maker>>> }
impl<'a> Making<'a> {
    pub fn new(index: &'a Arc<Index>, mapping: &'a Arc<Mapping>, searcher: &'a Searcher) -> Self { Making { index, mapping, searcher, open: RefCell::default() } }
    pub fn maker(&self, f: &Arc<FieldDef>, segment: u32) -> Rc<Maker> {
        self.open.borrow_mut().entry((segment, f.path.clone())).or_insert_with(|| Rc::new(Records::new(self.index, self.mapping, self.searcher, segment, None).maker(f))).clone()
    }
}

/// What's asked of some runtime fields, for each record. One of them has to be like that.
#[derive(Clone)]
struct Asking { of: Vec<(Arc<FieldDef>, Is)>, place: Place, failed: Failed }
impl std::fmt::Debug for Asking { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { for (field, is) in &self.of { write!(f, "{}: {is:?} ", field.path)? } Ok(()) } }
impl Check for Asking { fn weight(&self, _: EnableScoring<'_>) -> tantivy::Result<Box<dyn Ready>> { Ok(Box::new(self.clone())) } }
impl Ready for Asking { fn open(&self, reader: &SegmentReader, boost: Score) -> tantivy::Result<Box<dyn Tell>> { Ok(Box::new(Telling { boost: f64::from(boost), of: Mine::new(self.of.iter().map(|(f, is)| (self.place.maker(f, reader), is.clone())).collect()), failed: self.failed.clone() })) } }
struct Telling { of: Mine<Vec<(Maker, Is)>>, boost: f64, failed: Failed }
impl Tell for Telling {
    fn tell(&mut self, doc: DocId, _: &mut dyn FnMut() -> Score) -> Option<f64> {
        if self.failed.get().is_some() { return None }
        for (by, is) in self.of.iter() { match by.of(doc) { Ok(got) => if let Some(s) = is.score(&got) { return Some(s * self.boost) }, Err(e) => { self.failed.set(e); return None } } }
        None
    }
}

impl Ctx<'_> {
    pub fn making(&self) -> Place { Place { index: self.index.clone(), mapping: self.mapping.clone(), searcher: self.searcher.clone() } }
    /// The records whose values of a runtime field are like this, each with a score of 1, or how good they are.
    pub fn asking(&self, f: &FieldDef, is: Is) -> Res<Q> { self.asking_one(vec![(Arc::new(f.clone()), is)]) }
    /// The same for any of several fields.
    pub fn asking_one(&self, of: Vec<(Arc<FieldDef>, Is)>) -> Res<Q> {
        if let (Some((f, _)), Some(_)) = (of.first(), &self.nested) { return Err(inside_nested(f)) }
        let scored = of.iter().any(|(_, is)| matches!(is, Is::Good(..)));
        let ask = Asking { of, place: self.making(), failed: self.failed.clone() };
        let q: Q = Box::new(Late::new(self.guarded(constant(all(), 0.0))?, vec![(When::Must, Arc::new(ask))]));
        Ok(if scored { q } else { constant(q, 1.0) })
    }
    /// What a value in a query means for a runtime field. `None` when no record could have it. A day is just the moment it starts.
    pub fn meant(&self, f: &FieldDef, v: &Value) -> Res<Option<Is>> {
        if let Type::Point { .. } = f.ty { return Err(cant(format!("Geometry fields do not support exact searching, use dedicated geometry queries instead: [{}]", f.path))) }
        if let Some((formats, nanos)) = f.date() { let (low, _) = self.moment(formats, nanos, v)?; return Ok(Some(Is::IntsIn(low, low))) }
        if f.ty == Type::Ip { let (low, high) = self.addresses(f, v)?; return Ok(Some(Is::between(&Bound::Included(low), &Bound::Included(high)))) }
        if f.ty == Type::Bool && !(v.is_boolean() || v == "true" || v == "false") { return Err(cant(format!("Failed to parse value [{}] as only [true] or [false] are allowed.", plain_text(v).unwrap_or_else(|| v.to_string())))) }
        Ok(self.value_term(f, v)?.map(|t| Is::among(&[t])))
    }
}

/// Elasticsearch works these out for each nested object, as if it were a record.
pub fn inside_nested(f: &FieldDef) -> EsError { EsError::unsupported(format!("the runtime field [{}] inside [nested]", f.path)) }

impl Mapping {
    /// The same mapping with the runtime fields that a request has, which come before all others.
    pub fn with_runtime(self: &Arc<Self>, asked: &Value) -> Res<Arc<Mapping>> {
        let o = asked.as_object().ok_or_else(|| EsError::parse(format!("Unknown key for a {} in [runtime_mappings].", token(asked))))?;
        if o.is_empty() { return Ok(self.clone()) }
        let made = fields(&Value::Object(definitions(o, true)?), (&Value::Null, &BTreeMap::new()))?;
        Ok(Arc::new(self.also(made)))
    }
}
