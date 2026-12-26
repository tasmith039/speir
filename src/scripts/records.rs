//! What scripts see of a record: `doc`, `field()` and `params._source`.
use crate::columns;
use crate::error::{EsError, Res};
use crate::geo::{self, Point};
use crate::index::Index;
use crate::mapping::{self, FieldDef, Mapping, Precision, Type, Typed};
use crate::painless::{Going, List, Obj, Order, Run, Thing, Ty, V, argument, cast, moment, thrown, unsupported};
use crate::runtime::{Got, Maker, Unfilled};
use crate::vectors::{Stored, Vector};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use tantivy::columnar::Column;
use tantivy::schema::{Schema, Value as _};
use tantivy::{DocAddress, DocId, Searcher, SegmentReader, TERMINATED, TantivyDocument};

/// Which record it is, and which of the objects in it if it's about those.
type At = Rc<Cell<(DocId, i64)>>;
const NOWHERE: (DocId, i64) = (TERMINATED, 0);
/// The records of one segment, of which it's at one at a time. Or the objects that they have at `path`: then a script sees
/// one object, as if it were all there is in its record.
pub struct Records { home: Home, pub mapping: Arc<Mapping>, path: Option<Arc<str>>, at: At, fields: RefCell<HashMap<String, V>>, pub source: Rc<Source>, /** The runtime fields whose scripts led to this one, each of which reads the next. */ chain: Vec<String>, /** What went wrong last with the script of a runtime field. */ pub wrong: Wrong }
/// Where the records are.
#[derive(Clone)]
enum Home { Segment { index: Arc<Index>, searcher: Searcher, segment: u32 }, Unsaved(Rc<Unsaved>) }
type Wrong = Rc<RefCell<Option<EsError>>>;
/// What a script throws when it's because of another one. What that was is kept in `wrong`.
pub const INNER: &str = "ScriptException";
/// The longest chain of runtime fields.
const DEEPEST: usize = 5;

/// A record as it was sent.
pub struct Source { home: Home, mapping: Arc<Mapping>, path: Option<Arc<str>>, at: At, now: RefCell<Option<((DocId, i64), Rc<Value>)>>, map: RefCell<Option<((DocId, i64), V)>> }
impl Source {
    pub fn json(&self) -> Run<Rc<Value>> {
        let at = self.at.get();
        if let Some((d, v)) = &*self.now.borrow() && *d == at { return Ok(v.clone()) }
        // (One that's being saved still has everything.)
        let v = match &self.home { Home::Unsaved(u) => u.source.clone(), Home::Segment { .. } if self.mapping.keeps_all() => self.whole()?, Home::Segment { .. } => self.mapping.kept(&self.whole()?).unwrap_or(serde_json::json!({})) };
        let v = Rc::new(match &self.path { Some(p) => crate::search::object_alone(&v, p, at.1 as usize), None => v });
        *self.now.borrow_mut() = Some((at, v.clone()));
        Ok(v)
    }
    /// All of it, also what the index doesn't keep of it.
    fn whole(&self) -> Run<Value> {
        match &self.home {
            Home::Unsaved(u) => Ok(u.source.clone()),
            Home::Segment { index, searcher, segment } => index.source(&self.mapping, searcher, DocAddress::new(*segment, self.at.get().0), &|_| true).map(|s| s.1).or_else(|e| thrown("IllegalStateException", e.reason)),
        }
    }
    pub fn map(&self) -> Run<V> {
        let at = self.at.get();
        if let Some((d, v)) = &*self.map.borrow() && *d == at { return Ok(v.clone()) }
        let v = V::of(&*self.json()?, Order::Linked);
        *self.map.borrow_mut() = Some((at, v.clone()));
        Ok(v)
    }
}

impl Records {
    pub fn new(index: &Arc<Index>, mapping: &Arc<Mapping>, searcher: &Searcher, segment: u32, path: Option<&str>) -> Rc<Records> { Self::after(index, mapping, searcher, segment, path, vec![]) }
    /// What makes the values of a runtime field, for these records.
    pub fn maker(&self, f: &Arc<FieldDef>) -> Maker { Maker::new(f, Self::at_home(self.home.clone(), &self.mapping, None, self.chain.iter().cloned().chain([f.path.clone()]).collect())) }
    fn after(index: &Arc<Index>, mapping: &Arc<Mapping>, searcher: &Searcher, segment: u32, path: Option<&str>, chain: Vec<String>) -> Rc<Records> {
        Self::at_home(Home::Segment { index: index.clone(), searcher: searcher.clone(), segment }, mapping, path, chain)
    }
    fn at_home(home: Home, mapping: &Arc<Mapping>, path: Option<&str>, chain: Vec<String>) -> Rc<Records> {
        let (at, path) = (Rc::new(Cell::new(NOWHERE)), path.map(Arc::<str>::from));
        let source = Rc::new(Source { home: home.clone(), mapping: mapping.clone(), path: path.clone(), at: at.clone(), now: RefCell::default(), map: RefCell::default() });
        Rc::new(Records { home, mapping: mapping.clone(), path, at, fields: RefCell::default(), source, chain, wrong: Rc::default() })
    }
    /// The records of a segment that's known by its reader.
    pub fn of(index: &Arc<Index>, mapping: &Arc<Mapping>, searcher: &Searcher, reader: &SegmentReader, path: Option<&str>) -> Rc<Records> {
        let at = searcher.segment_readers().iter().position(|r| r.segment_id() == reader.segment_id()).expect("it's one of the searcher's");
        Self::new(index, mapping, searcher, at as u32, path)
    }
    pub fn go(&self, doc: DocId, object: i64) { self.at.set((doc, object)) }
    pub fn doc_id(&self) -> DocId { self.at.get().0 }
    /// The name of their index, if they're in one.
    pub fn index(&self) -> &str { match &self.home { Home::Segment { index, .. } => &index.name, Home::Unsaved(_) => "" } }
    /// What `params._fields` is.
    pub fn stored(self: &Rc<Self>) -> V { V::thing(Stores(self.clone())) }
    pub fn doc(self: &Rc<Self>) -> V { V::thing(Doc(self.clone())) }
    /// Whether scripts can ask for this field.
    fn has(&self, name: &str) -> bool { match &self.home { Home::Unsaved(u) => u.field(name).is_some(), Home::Segment { .. } => self.mapping.field(name).is_some() } }

    /// What `doc['name']` is.
    fn values(&self, name: &str) -> Run<V> {
        if let Some(v) = self.fields.borrow().get(name) { return Ok(v.clone()) }
        let v = V::thing(self.open(name)?);
        self.fields.borrow_mut().insert(name.into(), v.clone());
        Ok(v)
    }
    fn open(&self, name: &str) -> Run<Values> {
        let e = |e: tantivy::TantivyError| crate::painless::Thrown { class: "IllegalStateException", why: e.to_string() };
        let values = |kept| Ok(Values { kept, whose: None, at: self.at.clone(), now: RefCell::new((NOWHERE, vec![])) });
        let r = match &self.home { Home::Unsaved(u) => return values(u.open(name)?), Home::Segment { searcher, segment, .. } => searcher.segment_reader(*segment) };
        match name {
            mapping::INDEX => return values(Kept::Always(V::text(self.index()))),
            mapping::SEQ | mapping::VERSION => return values(Kept::Whole(r.fast_fields().u64(name).map_err(e)?)),
            mapping::ROUTING | mapping::SOURCE => return argument(format!("Fielddata is not supported on field [{name}] of type [{name}]")),
            mapping::ID => return argument("Fielddata access on the _id field is disallowed, you can re-enable it by updating the dynamic cluster setting: indices.id_field_data.enabled"),
            _ => {}
        }
        let Some(f) = self.mapping.valued(name) else { return argument(format!("No field found for [{name}] in mapping")) };
        if f.made.is_some() {
            if self.path.is_some() { return unsupported(format!("the runtime field [{name}] in scripts about nested objects")) }
            let chain = || self.chain.iter().chain([&f.path]).cloned().collect::<Vec<_>>().join(" -> ");
            if self.chain.contains(&f.path) { return argument(format!("Cyclic dependency detected while resolving runtime fields: {}", chain())) }
            if self.chain.len() >= DEEPEST { return argument(format!("Field requires resolving too many dependent fields: {}", chain())) }
            return values(Kept::Made(self.maker(&f), self.wrong.clone()))
        }
        if f.ty == mapping::Type::Binary && f.doc_values { return unsupported(format!("[{name}] of type [binary] in scripts")) }
        if f.nested.as_deref() != self.path.as_deref() { return values(Kept::None) }
        let whose = match &self.path { Some(_) => match self.mapping.objects_slot(&f) { Some(o) => r.fast_fields().column_opt::<i64>(o).map_err(e)?, None => None }, None => None };
        // (A segment that has none of its values doesn't say whose they are either.)
        if self.path.is_some() && whose.is_none() { return values(Kept::None) }
        let values = |kept| Ok(Values { whose: whose.clone(), ..values(kept)? });
        if let Some(space) = f.space() { return values(Kept::Vector(Stored::open(r, &f, space).map_err(e)?.map(Rc::new))) }
        let slot = f.values().or_else(|e| argument(e.of(self.index()).reason))?;
        values(match &f.ty {
            Type::Range(_) | Type::Shape { .. } => return unsupported(format!("[{}] fields in scripts", f.type_name())),
            Type::Float(_) => columns::floats(r, slot, &f.ty).map_err(e)?.map_or(Kept::None, Kept::Floats),
            Type::Keyword { .. } | Type::Flattened { .. } | Type::Ip | Type::Binary => columns::Words::open(r, &f, slot).map_err(e)?.map_or(Kept::None, |w| Kept::Words(w, f.ty == Type::Ip)),
            ty => r.fast_fields().column_opt::<i64>(slot).map_err(e)?.map_or(Kept::None, |c| Kept::Ints(c, As::of(ty))),
        })
    }
    /// What `field('name')` is.
    pub fn field(&self, name: &str) -> Run<V> {
        let (f, of) = match self.mapping.field(name) {
            None if mapping::METADATA.contains(&name) => (None, self.values(name)?),
            None => (None, V::Null),
            Some(f) if f.filled.is_some() && f.values().is_err() => return unsupported(format!("[field] on [{name}], which a script fills in, without [doc_values]")),
            // Without columns it's read from the record, which `doc['name']` doesn't do.
            Some(f) if matches!(f.ty, Type::Text { .. }) || f.made.is_none() && f.values().is_err() && matches!(f.ty, Type::Bool | Type::Int { .. } | Type::Float(_) | Type::Keyword { .. } | Type::Point { .. }) => (Some(f.clone()), V::thing(Values { kept: Kept::Text(self.source.clone(), f), whose: None, at: self.at.clone(), now: RefCell::new((NOWHERE, vec![])) })),
            Some(f) => (Some(f), self.values(name)?),
        };
        Ok(V::thing(Field { name: name.into(), of, f }))
    }
    /// A vector field: its vectors, and which one of this record's it is.
    pub fn vector(&self, name: &str) -> Run<(Rc<Stored>, crate::vectors::Space, usize)> {
        let not = |what: &str| thrown("ClassCastException", format!("class org.elasticsearch.script.field.{what} cannot be cast to class org.elasticsearch.script.field.vectors.DenseVectorDocValuesField"));
        let Some(f) = self.mapping.field(name) else { return not("EmptyField") };
        let Some(space) = f.space() else { return not("DocValuesField") };
        let V::Obj(o) = self.values(name)? else { return empty_vector() };
        if let Obj::Thing(t) = &*o && let Some(v) = t.any().and_then(|t| t.downcast_ref::<Values>()) && let Kept::Vector(Some(s)) = &v.kept { let (doc, object) = self.at.get(); return nth(doc, object, v.whose.as_ref()).map_or_else(empty_vector, |n| Ok((s.clone(), space, n))) }
        empty_vector()
    }
}
pub fn empty_vector<T>() -> Run<T> { argument("A document doesn't have a value for a vector field!") }

#[derive(Clone, Copy, PartialEq)]
enum As { Long, Unsigned, Bool, Date, Nanos, Point }
impl As {
    fn of(ty: &Type) -> As { match ty { Type::Bool => As::Bool, Type::Unsigned => As::Unsigned, Type::Date(_) => As::Date, Type::DateNanos(_) => As::Nanos, Type::Point { .. } => As::Point, _ => As::Long } }
    fn show(self, n: i64) -> V { match self { As::Long => V::Long(n), As::Bool => V::Bool(n != 0), As::Unsigned => V::Long(mapping::signed(n) as i64), As::Date => moment(n, 0), As::Nanos => moment(n.div_euclid(1_000_000), n.rem_euclid(1_000_000) as u32), As::Point => V::obj(Obj::Point(Point::of(n))) } }
}
enum Kept { None, Always(V), Whole(Column<u64>), Ints(Column<i64>, As), Floats(Column<f64>), Words(columns::Words, bool), Vector(Option<Rc<Stored>>), Text(Rc<Source>, Arc<FieldDef>), Made(Maker, Wrong), /** Those of a record that isn't in a segment yet. */ Given(Vec<V>, Arc<FieldDef>) }
impl Kept {
    /// The field, when its values were made or given.
    fn field(&self) -> Option<&Arc<FieldDef>> { match self { Kept::Made(m, _) => Some(m.field()), Kept::Given(_, f) => Some(f), _ => None } }
    /// The values of a record, or of one object in it: `whose` has the number of the object that each is of.
    fn read(&self, (doc, object): (DocId, i64), whose: Option<&Column<i64>>, out: &mut Vec<V>) -> Run<()> {
        let mine: Option<Vec<bool>> = whose.map(|w| w.values_for_doc(doc).map(|o| o == object).collect());
        let mine = |i: usize| mine.as_ref().is_none_or(|m| m.get(i) == Some(&true));
        let bad = |e: std::io::Error| crate::painless::Thrown { class: "IllegalStateException", why: e.to_string() };
        match self {
            Kept::None => {}
            Kept::Given(all, _) => out.extend(all.iter().cloned()),
            Kept::Always(v) => out.push(v.clone()),
            Kept::Whole(c) => out.extend(c.values_for_doc(doc).map(|n| V::Long(n as i64))),
            Kept::Ints(c, how) => {
                let show = |n: i64| how.show(n);
                if !c.get_cardinality().is_multivalue() && whose.is_none() { out.extend(c.first(doc).map(show)); return Ok(()) }
                let mut all: Vec<i64> = c.values_for_doc(doc).enumerate().filter(|(i, _)| mine(*i)).map(|v| v.1).collect();
                all.sort_unstable();
                out.extend(all.into_iter().map(show));
            }
            Kept::Floats(c) => { let mut all: Vec<f64> = c.values_for_doc(doc).enumerate().filter(|(i, _)| mine(*i)).map(|v| v.1).collect(); all.sort_by(f64::total_cmp); out.extend(all.into_iter().map(V::Double)) }
            Kept::Words(w, ip) => { let mut all: Vec<u64> = w.of(doc).enumerate().filter(|(i, _)| mine(*i)).map(|v| v.1).collect(); all.sort_unstable(); all.dedup(); for o in all { let s = w.text(o).map_err(bad)?; out.push(V::text(if *ip { crate::ip::text(&s) } else { s })) } }
            Kept::Vector(v) => if let Some(v) = v.as_ref().and_then(|s| s.get(doc, nth(doc, object, whose)?)) { out.push(numbers(&v)) },
            Kept::Made(by, wrong) => match by.of(doc) {
                Ok(Got::Words(w)) => out.extend(w.into_iter().map(|w| V::text(if by.field().ty == Type::Ip { crate::ip::text(&w) } else { w }))),
                Ok(Got::Floats(f)) => out.extend(f.into_iter().map(V::Double)),
                Ok(Got::Ints(n)) => out.extend(n.into_iter().map(|n| match by.field().ty { Type::Bool => V::Bool(n != 0), Type::Date(_) => moment(n, 0), Type::Point { .. } => V::obj(Obj::Point(Point::of(n))), _ => V::Long(n) })),
                Err(e) if e.kind == "script_exception" => { let why = e.reason.clone(); *wrong.borrow_mut() = Some(e); return thrown(INNER, why) }
                Err(e) => return argument(e.reason),
            },
            Kept::Text(source, f) if !matches!(f.ty, Type::Text { .. }) => out.extend(listed(f, crate::fields::collect(&source.mapping, f, &*source.json()?, None, None).0)),
            Kept::Text(source, f) => { let v = source.json()?; out.extend(source.mapping.texts(f, &v).or_else(|e| argument(e.reason))?.into_iter().map(V::text)) }
        }
        Ok(())
    }
}
/// Values as the record has them, in the order that columns would have them in.
fn listed(f: &FieldDef, all: Vec<Value>) -> Vec<V> {
    if let Type::Point { .. } = f.ty {
        let mut all: Vec<Point> = all.iter().map(|p| Point { lat: p["coordinates"][1].as_f64().unwrap_or(0.0), lon: p["coordinates"][0].as_f64().unwrap_or(0.0) }.snapped()).collect();
        all.sort_by(|a, b| a.lat.total_cmp(&b.lat).then(a.lon.total_cmp(&b.lon)));
        return all.into_iter().map(|p| V::obj(Obj::Point(p))).collect()
    }
    let mut all = all;
    match f.ty {
        Type::Keyword { .. } => { all.sort_by(|a, b| a.as_str().cmp(&b.as_str())); all.dedup() }
        Type::Float(_) => all.sort_by(|a, b| a.as_f64().unwrap_or(0.0).total_cmp(&b.as_f64().unwrap_or(0.0))),
        _ => all.sort_by_key(|v| v.as_i64().unwrap_or_else(|| v.as_bool().unwrap_or(false).into())),
    }
    all.iter().map(|v| match f.ty { Type::Float(_) => V::Double(v.as_f64().unwrap_or(0.0)), Type::Int { .. } => V::Long(v.as_i64().unwrap_or(0)), _ => V::of(v, Order::Linked) }).collect()
}
/// Which of a record's vectors is this object's.
fn nth(doc: DocId, object: i64, whose: Option<&Column<i64>>) -> Option<usize> { whose.map_or(Some(0), |w| w.values_for_doc(doc).position(|o| o == object)) }
/// The numbers of a vector, as an array.
pub fn numbers(v: &Vector) -> V { List::array(Ty::Float, match v { Vector::Floats(f) => f.iter().map(|x| V::Float(*x)).collect(), Vector::Bytes(b) => b.iter().map(|x| V::Float(f32::from(*x))).collect() }) }
/// How long a vector is. One of bits is as long as the root of how many are set.
pub fn magnitude(v: &Vector, bits: bool) -> f32 { match v { Vector::Bytes(b) if bits => (b.iter().map(|x| x.count_ones()).sum::<u32>() as f32).sqrt(), Vector::Floats(f) => f.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>().sqrt() as f32, Vector::Bytes(b) => (b.iter().map(|x| i64::from(*x) * i64::from(*x)).sum::<i64>() as f64).sqrt() as f32 } }

struct Doc(Rc<Records>);
impl Thing for Doc {
    fn class(&self) -> &'static str { "org.elasticsearch.search.lookup.LeafDocLookup" }
    fn get(&self, name: &str) -> Option<Run<V>> { Some(self.0.values(name)) }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        Some(match (name, args) {
            ("[]" | "get", [V::Str(f)]) => self.0.values(f),
            ("[]" | "get", [v]) => argument(format!("No field found for [{v}] in mapping")),
            ("containsKey", [V::Str(f)]) => Ok(V::Bool(self.0.has(f) || mapping::METADATA.contains(&&**f))),
            _ => thrown("UnsupportedOperationException", "null"),
        })
    }
}

/// What `params._fields` is: the fields with [store].
struct Stores(Rc<Records>);
impl Stores {
    fn open(&self, name: &str) -> Run<V> {
        let r = &self.0;
        if r.path.is_some() || mapping::METADATA.contains(&name) { return unsupported(format!("[{name}] in [_fields] {}", if r.path.is_some() { "of a nested object" } else { "in scripts" })) }
        let Some(f) = r.mapping.field(name).filter(|_| r.has(name)) else { return argument(format!("No field found for [{name}] in mapping")) };
        let all = if f.stored { crate::fields::stored(&r.mapping, name, &f, &r.source.whole()?).or_else(|e| argument(e.reason))? } else { vec![] };
        Ok(V::thing(Store(all.iter().map(|v| Ok(match (&f.ty, v) {
            (Type::Int { name: "long", .. }, v) if let Some(n) = v.as_i64() => V::Long(n),
            (Type::Float(Precision::Single | Precision::Half), v) if let Some(n) = v.as_f64() => V::Float(n as f32),
            (Type::Float(_), v) if let Some(n) = v.as_f64() => V::Double(n),
            (Type::Int { .. } | Type::Bool, v) | (Type::Text { .. } | Type::Keyword { .. } | Type::Date(_) | Type::Ip, v @ Value::String(_)) => V::of(v, Order::Linked),
            _ => return unsupported(format!("[{name}] of type [{}] in [_fields] in scripts", f.type_name())),
        })).collect::<Run<_>>()?)))
    }
}
impl Thing for Stores {
    fn class(&self) -> &'static str { "org.elasticsearch.search.lookup.LeafStoredFieldsLookup" }
    fn get(&self, name: &str) -> Option<Run<V>> { Some(self.open(name)) }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        Some(match (name, args) {
            ("[]" | "get", [v]) => self.open(&v.to_string()),
            ("containsKey", [v]) => Ok(V::Bool(self.0.has(&v.to_string()))),
            _ => thrown("UnsupportedOperationException", "null"),
        })
    }
}
/// One of those fields in a record.
struct Store(Vec<V>);
impl Thing for Store {
    fn class(&self) -> &'static str { "org.elasticsearch.search.lookup.FieldLookup" }
    fn get(&self, name: &str) -> Option<Run<V>> { Some(Ok(match name { "value" => self.0.first().cloned().unwrap_or(V::Null), "values" => List::new(self.0.clone()), "empty" => V::Bool(self.0.is_empty()), _ => return None })) }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> { match (name, args) { ("getValue", []) => self.get("value"), ("getValues", []) => self.get("values"), ("isEmpty", []) => self.get("empty"), _ => None } }
}

/// A record that's being saved, as the scripts of mapped fields see it. It isn't in the index yet.
pub struct Unsaved { mapping: Arc<Mapping>, schema: Schema, doc: RefCell<TantivyDocument>, words: RefCell<Words>, source: Value, done: RefCell<HashMap<String, Rc<Filled>>>, /** The fields whose scripts are running. */ going: RefCell<Vec<String>> }
/// The different values of keyword fields, by slot.
type Words = BTreeMap<String, BTreeSet<String>>;
/// What the script of a field gave, and why it stopped.
pub type Filled = (Vec<Typed>, Option<Unfilled>);
impl Unsaved {
    pub fn new(mapping: &Arc<Mapping>, schema: &Schema, doc: TantivyDocument, words: Words, source: &Value) -> Unsaved { Unsaved { mapping: mapping.clone(), schema: schema.clone(), doc: doc.into(), words: words.into(), source: source.clone(), done: RefCell::default(), going: RefCell::default() } }
    /// What it was made from, when all scripts have run.
    pub fn back(&self) -> (TantivyDocument, Words) { (self.doc.take(), self.words.take()) }
    /// The values for a field with a script, which runs once.
    pub fn fill(self: &Rc<Self>, f: &Arc<FieldDef>) -> Rc<Filled> {
        if let Some(done) = self.done.borrow().get(&f.path) { return done.clone() }
        self.going.borrow_mut().push(f.path.clone());
        let filled = Rc::new(Maker::new(f, Records::at_home(Home::Unsaved(self.clone()), &self.mapping, None, vec![])).filled());
        self.going.borrow_mut().pop();
        self.done.borrow_mut().insert(f.path.clone(), filled.clone());
        filled
    }
    /// Runtime fields aren't there yet.
    fn field(&self, name: &str) -> Option<Arc<FieldDef>> { self.mapping.valued(name).filter(|f| f.made.is_none()).or_else(|| self.mapping.own(name).cloned()) }
    /// The values of a field, as a column would have them.
    fn open(self: &Rc<Self>, name: &str) -> Run<Kept> {
        if name.starts_with('_') { return unsupported(format!("[{name}] in the script of a mapped field")) }
        let Some(f) = self.field(name) else { return argument(format!("No field found for [{name}] in mapping")) };
        if f.nested.is_some() { return Ok(Kept::None) }
        let slot = f.values().or_else(|e| argument(e.reason))?;
        let typed = if f.filled.is_some() {
            if let Some(at) = self.going.borrow().iter().position(|p| *p == f.path) { return thrown("IllegalStateException", format!("Loop in field resolution detected: {}->{}", self.going.borrow()[at..].join("->"), f.path)) }
            let filled = self.fill(&f);
            if let Some(e) = &filled.1 { return thrown(INNER, e.why.reason.clone()) }
            filled.0.iter().filter_map(|v| match v { Typed::Str(s) if f.ty != Type::Ip => self.mapping.convert(&f, &serde_json::json!(s)).ok()?, v => Some(v.clone()) }).collect()
        } else {
            let field = self.schema.get_field(slot).or_else(|e| argument(e.to_string()))?;
            let doc = self.doc.borrow();
            let all = doc.get_all(field);
            match &f.ty {
                Type::Keyword { .. } | Type::Ip => self.words.borrow().get(slot).into_iter().flatten().cloned().map(Typed::Str).collect(),
                Type::Float(_) => all.filter_map(|v| v.as_f64()).map(|n| Typed::Float(columns::scale(&f.ty).map_or(n, |s| columns::steps(n, s)))).collect(),
                Type::Int { .. } | Type::Unsigned | Type::Bool | Type::Date(_) | Type::DateNanos(_) | Type::Point { .. } => all.filter_map(|v| v.as_i64()).map(Typed::Int).collect(),
                _ => return unsupported(format!("[{name}] of type [{}] in the script of a mapped field", f.type_name())),
            }
        };
        Ok(Kept::Given(as_in_columns(typed).into_iter().map(|v| match v { Typed::Str(w) => V::text(if f.ty == Type::Ip { crate::ip::text(&w) } else { w }), Typed::Int(n) => As::of(&f.ty).show(n), Typed::Float(n) => V::Double(n) }).collect(), f))
    }
}
/// In order, and each word once.
fn as_in_columns(mut all: Vec<Typed>) -> Vec<Typed> {
    all.sort_by(|a, b| match (a, b) { (Typed::Str(a), Typed::Str(b)) => a.cmp(b), (Typed::Int(a), Typed::Int(b)) => a.cmp(b), (Typed::Float(a), Typed::Float(b)) => a.total_cmp(b), _ => std::cmp::Ordering::Equal });
    if let Some(Typed::Str(_)) = all.first() { all.dedup() }
    all
}
/// The values that the index has of a field that a script filled in.
pub fn in_columns(searcher: &Searcher, at: DocAddress, f: &FieldDef) -> Res<Vec<Typed>> {
    let (r, slot) = (searcher.segment_reader(at.segment_ord), f.values()?);
    Ok(as_in_columns(match &f.ty {
        Type::Keyword { .. } | Type::Ip => match columns::Words::open(r, f, slot)? { Some(w) => w.of(at.doc_id).map(|o| Ok(Typed::Str(w.text(o)?))).collect::<Res<_>>()?, None => vec![] },
        Type::Float(_) => columns::floats(r, slot, &f.ty)?.into_iter().flat_map(|c| c.values_for_doc(at.doc_id).collect::<Vec<_>>()).map(Typed::Float).collect(),
        _ => r.fast_fields().column_opt::<i64>(slot)?.into_iter().flat_map(|c| c.values_for_doc(at.doc_id).collect::<Vec<_>>()).map(Typed::Int).collect(),
    }))
}

/// What `doc['field']` is: a list of its values in this record, in order.
struct Values { kept: Kept, whose: Option<Column<i64>>, at: At, now: RefCell<((DocId, i64), Vec<V>)> }
const CHANGES: [&str; 10] = ["add", "addAll", "remove", "removeAll", "removeIf", "retainAll", "clear", "set", "replaceAll", "sort"];
impl Values {
    fn with<T>(&self, f: impl FnOnce(&[V]) -> T) -> Run<T> {
        let at = self.at.get();
        if self.now.borrow().0 != at { let mut now = self.now.borrow_mut(); now.0 = NOWHERE; now.1.clear(); self.kept.read(at, self.whose.as_ref(), &mut now.1)?; now.0 = at }
        Ok(f(&self.now.borrow().1))
    }
    fn vector(&self) -> Run<Vector> { let (doc, object) = self.at.get(); match &self.kept { Kept::Vector(Some(s)) => nth(doc, object, self.whose.as_ref()).and_then(|n| s.get(doc, n)).map_or_else(empty_vector, Ok), _ => empty_vector() } }
    fn bits(&self) -> bool { matches!(&self.kept, Kept::Vector(Some(s)) if s.space.element == crate::vectors::Element::Bit) }
    fn first(&self) -> Run<V> { self.with(|v| v.first().cloned())?.map_or_else(|| thrown("IllegalStateException", "A document doesn't have a value for a field! Use doc[<field>].size()==0 to check if a document is missing a field!"), Ok) }
    fn nth(&self, i: &V) -> Run<V> {
        let i = cast(i.clone(), &Ty::Int, false)?.long()?;
        if let Kept::Vector(_) = self.kept { return self.no_value() }
        self.first()?;
        self.with(|v| usize::try_from(i).ok().and_then(|i| v.get(i)).cloned())?.map_or_else(|| thrown("IndexOutOfBoundsException", format!("A document doesn't have a value for a field at position [{i}]!")), Ok)
    }
    fn no_value<T>(&self) -> Run<T> { thrown("UnsupportedOperationException", "accessing a vector field's value through 'get' or 'value' is not supported, use 'vectorValue' or 'magnitude' instead.") }
    fn is_points(&self) -> bool { match &self.kept { Kept::Ints(_, As::Point) => true, k => k.field().is_some_and(|f| matches!(f.ty, Type::Point { .. })) } }
    fn points(&self) -> Run<Vec<Point>> { self.with(|v| v.iter().filter_map(point).collect()) }
    /// How far the first point is, for those methods of a place.
    fn far(&self, name: &str, args: &[V]) -> Run<Option<V>> {
        let (plain, default) = name.strip_suffix("WithDefault").map_or((name, None), |n| (n, args.last()));
        let args = if default.is_some() { &args[..args.len() - 1] } else { args };
        let hash = plain == "geohashDistance";
        if !(["arcDistance", "planeDistance"].contains(&plain) && args.len() == 2 || hash && args.len() == 1) { return Ok(None) }
        if let Some(d) = default && self.with(<[V]>::is_empty)? { return d.double().map(|d| Some(V::Double(d))) }
        self.first()?;
        let to = if hash { let s = args[0].str()?; let q = geo::hash_square(&s).or_else(|e| argument(e.reason))?; Point::of((q.low.0 << 32) | i64::from(q.low.1 as i32 as u32)) } else { Point { lat: args[0].double()?, lon: args[1].double()? } };
        let from = self.points()?[0];
        Ok(Some(V::Double(if plain == "planeDistance" { geo::flat(from, to) } else { geo::distance(from, to) })))
    }
}
pub fn point(v: &V) -> Option<Point> { if let V::Obj(o) = v && let Obj::Point(p) = &**o { Some(*p) } else { None } }
impl Thing for Values {
    fn class(&self) -> &'static str {
        match &self.kept {
            k if let Some(f) = k.field() => match f.ty { Type::Bool => "org.elasticsearch.index.fielddata.ScriptDocValues.Booleans", Type::Date(_) | Type::DateNanos(_) => "org.elasticsearch.index.fielddata.ScriptDocValues.Dates", Type::Point { .. } => "org.elasticsearch.index.fielddata.ScriptDocValues.GeoPoints", Type::Float(_) => "org.elasticsearch.index.fielddata.ScriptDocValues.Doubles", Type::Int { .. } | Type::Unsigned => "org.elasticsearch.index.fielddata.ScriptDocValues.Longs", _ => "org.elasticsearch.index.fielddata.ScriptDocValues.Strings" },
            Kept::Ints(_, As::Bool) => "org.elasticsearch.index.fielddata.ScriptDocValues.Booleans", Kept::Ints(_, As::Date | As::Nanos) => "org.elasticsearch.index.fielddata.ScriptDocValues.Dates", Kept::Ints(_, As::Point) => "org.elasticsearch.index.fielddata.ScriptDocValues.GeoPoints",
            Kept::Floats(..) => "org.elasticsearch.index.fielddata.ScriptDocValues.Doubles", Kept::Words(..) | Kept::Always(_) | Kept::Text(..) => "org.elasticsearch.index.fielddata.ScriptDocValues.Strings", Kept::Vector(_) => "org.elasticsearch.index.mapper.vectors.DenseVectorScriptDocValues", _ => "org.elasticsearch.index.fielddata.ScriptDocValues.Longs",
        }
    }
    fn any(&self) -> Option<&dyn std::any::Any> { Some(self) }
    fn get(&self, name: &str) -> Option<Run<V>> {
        let vector = matches!(self.kept, Kept::Vector(_));
        Some(match name {
            "value" if vector => self.no_value(),
            "value" => self.first(),
            "values" => argument("Illegal list shortcut value [values]."),
            "length" => self.with(|v| V::Int(v.len() as i32)),
            "empty" => self.with(|v| V::Bool(v.is_empty())),
            "vectorValue" if vector => self.vector().map(|v| numbers(&v)),
            "magnitude" if vector => self.vector().map(|v| V::Float(magnitude(&v, self.bits()))),
            "lat" | "lon" if self.is_points() => self.first().map(|v| point(&v).map_or(V::Null, |p| V::Double(if name == "lat" { p.lat } else { p.lon }))),
            "lats" | "lons" if self.is_points() => self.points().map(|p| List::array(Ty::Double, p.iter().map(|p| V::Double(if name == "lats" { p.lat } else { p.lon })).collect())),
            "centroid" if self.is_points() => self.points().and_then(|p| if p.is_empty() { self.first() } else { let n = p.len() as f64; Ok(V::obj(Obj::Point(Point { lat: p.iter().map(|p| p.lat).sum::<f64>() / n, lon: p.iter().map(|p| p.lon).sum::<f64>() / n }))) }),
            "boundingBox" if self.is_points() => unsupported(format!("[{name}] in scripts")),
            n if n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty() => self.nth(&V::Int(n.parse().unwrap_or(i32::MAX))),
            _ => return None,
        })
    }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        Some(match (name, args) {
            ("get" | "[]", [i]) => self.nth(i),
            ("size", []) => self.with(|v| V::Int(v.len() as i32)),
            ("isEmpty", []) => self.with(|v| V::Bool(v.is_empty())),
            (n, []) if let Some(n) = n.strip_prefix("get").filter(|n| !n.is_empty()) => { let mut c = n.chars(); let n: String = c.next().into_iter().flat_map(char::to_lowercase).chain(c).collect(); return if ["value", "vectorValue", "magnitude", "lat", "lon", "lats", "lons"].contains(&&*n) { self.get(&n) } else { None } }
            (n, _) if CHANGES.contains(&n) => thrown("UnsupportedOperationException", "doc values are unmodifiable"),
            (n, args) if self.is_points() => match self.far(n, args) { Ok(None) => return None, Ok(Some(v)) => Ok(v), Err(t) => Err(t) },
            _ => return None,
        })
    }
    fn items(&self) -> Option<Run<Vec<V>>> { Some(if let Kept::Vector(_) = self.kept { self.no_value() } else { self.with(<[V]>::to_vec) }) }
}

/// What `field('name')` is: something that knows what to give when there's no value.
struct Field { name: Rc<str>, of: V, f: Option<Arc<FieldDef>> }
impl Field {
    fn values(&self) -> Option<&Values> { if let V::Obj(o) = &self.of && let Obj::Thing(t) = &**o { t.any()?.downcast_ref() } else { None } }
    fn all(&self) -> Run<Vec<V>> { self.values().map_or(Ok(vec![]), |v| v.with(<[V]>::to_vec)) }
    /// A value as this kind of field has it.
    fn own(&self, v: V) -> V {
        let Some(f) = &self.f else { return v };
        match (&f.ty, v) {
            (Type::Int { name, .. }, V::Long(n)) if *name != "long" => V::Int(n as i32),
            (Type::Float(Precision::Single | Precision::Half), V::Double(n)) => V::Float(n as f32),
            (Type::Ip, V::Str(s)) => crate::ip::parse(&s).map_or(V::Null, |a| V::thing(crate::painless::Ip(a))),
            (_, v) => v,
        }
    }
    /// The default a method was given, as this kind of field has it.
    fn default(&self, v: &V) -> Run<V> {
        let Some(f) = &self.f else { return Ok(v.clone()) };
        let ty = match f.ty { Type::Int { name: "long", .. } | Type::Unsigned => Ty::Long, Type::Int { .. } => Ty::Int, Type::Float(Precision::Single | Precision::Half) => Ty::Float, Type::Float(_) => Ty::Double, Type::Bool => Ty::Bool, _ => return Ok(v.clone()) };
        cast(v.clone(), &ty, false)
    }
    fn nth(&self, i: i64, default: &V) -> Run<V> {
        if let (Some(v), Some(space)) = (self.values(), self.f.as_ref().and_then(|f| f.space())) { return Ok(v.vector().map_or_else(|_| default.clone(), |of| V::thing(Dense(Some(of), space)))) }
        match usize::try_from(i).ok().and_then(|i| self.all().map(|a| a.into_iter().nth(i)).transpose()) { Some(v) => v.map(|v| self.own(v)), None => self.default(default) }
    }
}
impl Thing for Field {
    fn class(&self) -> &'static str {
        match self.f.as_ref().map(|f| &f.ty) {
            None if self.of.is_null() => "org.elasticsearch.script.field.EmptyField", None => "org.elasticsearch.script.field.DelegateDocValuesField",
            Some(Type::Int { name: "integer" | "token_count", .. }) => "org.elasticsearch.script.field.IntegerDocValuesField", Some(Type::Int { .. }) => "org.elasticsearch.script.field.LongDocValuesField", Some(Type::Unsigned) => "org.elasticsearch.script.field.UnsignedLongDocValuesField", Some(Type::Float(Precision::Single)) => "org.elasticsearch.script.field.FloatDocValuesField",
            Some(Type::Float(_)) => "org.elasticsearch.script.field.DoubleDocValuesField", Some(Type::Bool) => "org.elasticsearch.script.field.BooleanDocValuesField", Some(Type::Date(_)) => "org.elasticsearch.script.field.DateMillisDocValuesField", Some(Type::DateNanos(_)) => "org.elasticsearch.script.field.DateNanosDocValuesField",
            Some(Type::Ip) => "org.elasticsearch.script.field.IpDocValuesField", Some(Type::Point { .. }) => "org.elasticsearch.script.field.GeoPointDocValuesField", Some(Type::Vector(_)) => "org.elasticsearch.script.field.vectors.DenseVectorDocValuesField", Some(Type::Text { .. }) => "org.elasticsearch.script.field.TextDocValuesField", Some(_) => "org.elasticsearch.script.field.KeywordDocValuesField",
        }
    }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        let int = |v: &V| cast(v.clone(), &Ty::Int, false).and_then(|v| v.long());
        if self.f.is_none() && !self.of.is_null() && name == "get" { return None }
        let (ip, big, vector) = (self.f.as_ref().is_some_and(|f| f.ty == Type::Ip), self.f.as_ref().is_some_and(|f| f.ty == Type::Unsigned), self.f.as_ref().is_some_and(|f| f.space().is_some()));
        let text = |i: i64, default: &V| self.all().map(|a| usize::try_from(i).ok().and_then(|i| a.into_iter().nth(i)).unwrap_or_else(|| default.clone()));
        let whole = |v: V| match v { V::Long(n) => V::obj(Obj::Big(i128::from(n as u64))), v => v };
        Some(match (name, args) {
            ("getName", []) => Ok(V::text(&self.name)),
            ("size", []) => self.all().map(|a| V::Int(a.len() as i32)),
            ("isEmpty", []) => self.all().map(|a| V::Bool(a.is_empty())),
            ("iterator", []) => self.all().and_then(|a| Ok(V::obj(Obj::Iter(RefCell::new(Going::over(&List::fixed(a.into_iter().map(|v| self.own(v)).collect()))?))))),
            ("get", []) if vector => self.nth(0, &V::Null).map(|v| if v.is_null() { V::thing(Dense(None, self.f.as_ref().and_then(|f| f.space()).expect("it has vectors"))) } else { v }),
            ("get" | "[]", [d]) if name == "get" => self.nth(0, d),
            ("get", [i, d]) => int(i).and_then(|i| self.nth(i, d)),
            ("asString", [d]) if ip => text(0, d),
            ("asString", [i, d]) if ip => int(i).and_then(|i| text(i, d)),
            ("asStrings", []) if ip => self.all().map(List::new),
            ("getValue", [d]) if big => self.nth(0, d),
            ("getValue", [i, d]) if big => int(i).and_then(|i| self.nth(i, d)),
            ("getValues", []) if big => self.all().map(|a| List::array(Ty::Long, a)),
            ("asBigInteger", [d]) if big => text(0, d).map(whole),
            ("asBigInteger", [i, d]) if big => int(i).and_then(|i| text(i, d)).map(whole),
            ("asBigIntegers", []) if big => self.all().map(|a| List::new(a.into_iter().map(whole).collect())),
            _ => return None,
        })
    }
    fn get(&self, name: &str) -> Option<Run<V>> { match name { "name" => Some(Ok(V::text(&self.name))), "empty" => self.call("isEmpty", &[]), _ => None } }
    fn text(&self) -> String { format!("{}@{:x}", self.class(), std::ptr::from_ref(self).addr() as u32) }
    fn loops(&self) -> Option<Run<Vec<V>>> { Some(self.all().map(|a| a.into_iter().map(|v| self.own(v)).collect())) }
}

/// The vector that `field('name').get()` gives, or that there is none.
struct Dense(Option<Vector>, crate::vectors::Space);
impl Thing for Dense {
    fn class(&self) -> &'static str { if self.0.is_some() { "org.elasticsearch.script.field.vectors.KnnDenseVector" } else { "org.elasticsearch.script.field.vectors.DenseVector.1" } }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> {
        // (Its size is how many vectors there are, not how long one is.)
        match (name, args) { ("isEmpty", []) => return Some(Ok(V::Bool(self.0.is_none()))), ("size", []) => return Some(Ok(V::Int(self.0.is_some().into()))), _ => {} }
        let there = || self.0.as_ref().map_or_else(|| argument("Dense vector value missing for a field, use isEmpty() to check for a missing vector value"), Ok);
        Some(match (name, args) {
            ("getMagnitude", []) => there().map(|v| V::Float(magnitude(v, self.1.element == crate::vectors::Element::Bit))), ("getVector", []) => there().map(numbers), ("getDims", []) => there().map(|_| V::Int(self.1.dims as i32)),
            ("cosineSimilarity" | "dotProduct" | "l1Norm" | "l2Norm" | "hamming", [q]) => there().and_then(|v| super::scoring::plain(q, v).and_then(|q| super::scoring::compare(name, &q, v))).map(V::Double),
            _ => return None,
        })
    }
}

