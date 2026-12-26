//! What scripts work with: Java's values, which are compared, written and kept in order the way Java does it.
use super::changes::{Going, Rules};
use super::limits::{self, Down};
use super::library::{Fun, Matching, Stream};
use super::time::Time;
use crate::analysis::java::Pattern;
use crate::geo::Point;
use crate::numbers::{java_number, java_single};
use indexmap::IndexMap;
use indexmap::map::raw_entry_v1::RawEntryApiV1;
use serde_json::{Map, Number, Value};
use std::cell::{Cell, RefCell};
use std::hash::{BuildHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

/// Something thrown, by Java's name for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Thrown { pub class: &'static str, pub why: String }
pub type Run<T> = Result<T, Thrown>;
pub fn thrown<T>(class: &'static str, why: impl Into<String>) -> Run<T> { Err(Thrown { class, why: why.into() }) }
/// Something that Elasticsearch can do and Speir can't. A script can't catch it, as what it does then would be a wrong answer.
pub fn unsupported<T>(what: impl std::fmt::Display) -> Run<T> { thrown("UnsupportedError", format!("Speir doesn't support {what}")) }
pub fn argument<T>(why: impl Into<String>) -> Run<T> { thrown("IllegalArgumentException", why) }
pub fn nothing<T>(what: &str) -> Run<T> { thrown("NullPointerException", format!("cannot access method/field [{what}] from a null def reference")) }

#[derive(Clone)]
pub enum V { Null, Bool(bool), Byte(i8), Short(i16), Char(u16), Int(i32), Long(i64), Float(f32), Double(f64), Str(Arc<str>), List(Rc<List>), Map(Rc<Dict>), Set(Rc<Dict>), Obj(Rc<Obj>) }

/// A list, or an array when it says of what.
pub struct List { pub all: RefCell<Vec<V>>, pub of: Option<super::Ty>, pub fixed: bool, pub changes: Cell<u32>, /** What it was made from, and how often that had changed. */ pub part: Option<(V, u32)> }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Order { Hash, Linked, Sorted, /** A record in a pipeline: its fields, and then what else it has, each as in a map of their own. */ Record }
/// A map, or a set, of which only the keys count.
pub struct Dict { pub all: RefCell<IndexMap<Key, V>>, pub order: Order, pub fixed: bool, room: Cell<usize>, changes: Cell<u32>, pub view: Option<View>, /** What a script may do with it, if it's [ctx]. */ pub rules: Option<Rules> }
/// The keys or the entries of a map: a set that changes with it.
pub struct View { pub of: Rc<Dict>, pub entries: bool, seen: Cell<u32> }

/// Something with fields and methods that isn't one of the usual ones, such as the values of a field.
pub trait Thing {
    fn class(&self) -> &'static str;
    fn get(&self, _name: &str) -> Option<Run<V>> { None }
    fn set(&self, _name: &str, _v: &V) -> Option<Run<()>> { None }
    fn call(&self, _name: &str, _args: &[V]) -> Option<Run<V>> { None }
    /// What's in it, if it's like a list.
    fn items(&self) -> Option<Run<Vec<V>>> { None }
    /// What `for` goes through, for something that isn't a list otherwise.
    fn loops(&self) -> Option<Run<Vec<V>>> { None }
    /// To find out what it really is.
    fn any(&self) -> Option<&dyn std::any::Any> { None }
    /// What it is as a number, for one of a class of its own.
    fn whole(&self) -> Option<i64> { None }
    /// What it is in an answer, if it isn't a list.
    fn json(&self) -> Option<Value> { None }
    /// Something that leads on to other things.
    fn holds(&self) -> Option<V> { None }
    fn text(&self) -> String { self.class().rsplit('.').next().unwrap_or_default().into() }
}
pub enum Obj {
    Builder(RefCell<String>), Pattern(Arc<Pattern>, String), Matcher(RefCell<Matching>), Fun(Fun), Iter(RefCell<Going>), Entry(V, RefCell<V>, Option<Rc<Dict>>),
    Stream(RefCell<Option<Stream>>), Optional(Option<V>), Collector(super::library::Collector), Stats(super::library::Stats), Time(Time), Point(Point), Big(i128), Error(Thrown), Thing(Box<dyn Thing>),
    /// A word that a token filter asks about: it reads like a text, but Java has it as something else, which is never the same as a String.
    Term(Arc<str>),
}

/// A value as the key of a map, or in a set: equal to another as Java's `equals` says.
#[derive(Clone)]
pub struct Key(pub V, /** As Java does, what it was when it was put in. */ i32);
impl Key { pub fn new(v: V) -> Key { let hash = v.hash(); Key(v, hash) } }
impl PartialEq for Key { fn eq(&self, o: &Key) -> bool { self.1 == o.1 && (self.0.is(&o.0) || self.0.equals(&o.0)) } }
impl Eq for Key {}
impl Hash for Key { fn hash<H: Hasher>(&self, h: &mut H) { h.write_i32(self.1) } }

impl List {
    fn made(all: Vec<V>, of: Option<super::Ty>, fixed: bool, part: Option<(V, u32)>) -> V { V::List(Rc::new(List { all: RefCell::new(all), of, fixed, changes: Cell::new(0), part })) }
    pub fn new(all: Vec<V>) -> V { List::made(all, None, false, None) }
    pub fn fixed(all: Vec<V>) -> V { List::made(all, None, true, None) }
    pub fn array(of: super::Ty, all: Vec<V>) -> V { List::made(all, Some(of), false, None) }
    pub fn part(all: Vec<V>, of: &V) -> V { List::made(all, None, false, Some((of.clone(), of.changes()))) }
}
impl Dict {
    pub fn of(order: Order) -> Dict { Dict { all: Default::default(), order, fixed: false, room: Cell::new(16), changes: Cell::new(0), view: None, rules: None } }
    /// Its keys or its entries, as a set.
    pub fn view(self: &Rc<Dict>, entries: bool) -> V { let mut d = Dict::of(Order::Linked); d.view = Some(View { of: self.clone(), entries, seen: Cell::new(self.changes().wrapping_sub(1)) }); d.live(); V::Set(Rc::new(d)) }
    pub fn changes(&self) -> u32 { self.view.as_ref().map_or(self.changes.get(), |v| v.of.changes()) }
    fn change(&self) { self.changes.set(self.changes.get().wrapping_add(1)) }
    /// The keys of a map are always those that it has now.
    fn live(&self) {
        let Some(v) = self.view.as_ref().filter(|v| v.seen.get() != v.of.changes()) else { return };
        v.seen.set(v.of.changes());
        let now = v.of.pairs().into_iter().map(|(k, x)| (Key::new(if v.entries { V::obj(Obj::Entry(k, RefCell::new(x), Some(v.of.clone()))) } else { k }), V::Null)).collect();
        *self.all.borrow_mut() = now;
    }
    pub fn empty(&self) { self.all.borrow_mut().clear(); self.change() }
    pub fn filled(order: Order, all: impl IntoIterator<Item = (V, V)>) -> Rc<Dict> { let d = Dict::of(order); for (k, v) in all { if !limits::fits(0) { break } d.put(k, v); } Rc::new(d) }
    pub fn fixed(order: Order, all: impl IntoIterator<Item = (V, V)>) -> Rc<Dict> { let mut d = Dict::of(order); d.fixed = true; for (k, v) in all { d.put(k, v); } Rc::new(d) }
    /// As `new HashMap(all)` makes room.
    pub fn sized(order: Order, all: Vec<(V, V)>) -> Rc<Dict> {
        let d = Dict::of(order);
        d.room.set(((all.len() as f32 / 0.75 + 1.0) as usize).next_power_of_two());
        for (k, v) in all { d.put(k, v); }
        Rc::new(d)
    }
    pub fn set(order: Order, all: impl IntoIterator<Item = V>) -> V { V::Set(Dict::filled(order, all.into_iter().map(|k| (k, V::Null)))) }
    pub fn put(&self, k: V, v: V) -> Option<V> {
        let k = Key::new(k);
        // Looked for first, as what's compared with it may be this map.
        let at = self.all.borrow().get_index_of(&k);
        let mut all = self.all.borrow_mut();
        let before = all.len();
        let old = match at { Some(i) => all.get_index_mut(i).map(|(_, old)| std::mem::replace(old, v)), None => { let mut h = all.hasher().build_hasher(); k.hash(&mut h); if let indexmap::map::raw_entry_v1::RawEntryMut::Vacant(e) = all.raw_entry_mut_v1().from_hash(h.finish(), |_| false) { e.insert(k, v); } None } };
        while all.len() * 4 > self.room.get() * 3 { self.room.set(self.room.get() * 2) }
        if before != all.len() { self.change() }
        old
    }
    pub fn get(&self, k: &V) -> Option<V> { self.live(); self.all.borrow().get(&Key::new(k.clone())).cloned() }
    pub fn named(&self, k: &str) -> Option<V> { self.get(&V::text(k)) }
    pub fn has(&self, k: &V) -> bool { self.live(); self.all.borrow().contains_key(&Key::new(k.clone())) }
    pub fn remove(&self, k: &V) -> Option<V> { let at = self.all.borrow().get_index_of(&Key::new(k.clone())); let old = at.and_then(|i| self.all.borrow_mut().shift_remove_index(i)).map(|p| p.1); if old.is_some() { self.change() } old }
    pub fn len(&self) -> usize { self.live(); self.all.borrow().len() }
    /// What's in it, in the order Java goes through it.
    pub fn pairs(&self) -> Vec<(V, V)> {
        self.live();
        let mut all: Vec<(Key, V)> = self.all.borrow().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        match self.order {
            Order::Linked => {}
            Order::Hash => { let room = self.room.get() as u32 - 1; all.sort_by_key(|(k, _)| { let h = k.1 as u32; (h ^ (h >> 16)) & room }) }
            Order::Sorted => all.sort_by(|a, b| compare(&a.0.0, &b.0.0).unwrap_or(std::cmp::Ordering::Equal)),
            Order::Record => {
                let other = |k: &Key| matches!(&k.0, V::Str(s) if crate::ingest::METADATA.contains(&&**s));
                let fields = all.iter().filter(|(k, _)| !other(k)).count();
                let mut room = 16;
                while fields * 4 > room * 3 { room *= 2 }
                all.sort_by_key(|(k, _)| { let (h, o) = (k.1 as u32, other(k)); (o, (h ^ (h >> 16)) & (if o { 15 } else { room as u32 - 1 })) })
            }
        }
        all.into_iter().map(|(k, v)| (k.0, v)).collect()
    }
    pub fn keys(&self) -> Vec<V> { self.pairs().into_iter().map(|p| p.0).collect() }
}

impl V {
    pub fn text(s: impl AsRef<str>) -> V { V::Str(s.as_ref().into()) }
    pub fn obj(o: Obj) -> V { V::Obj(Rc::new(o)) }
    pub fn thing(t: impl Thing + 'static) -> V { V::obj(Obj::Thing(Box::new(t))) }
    pub fn time(t: Time) -> V { V::obj(Obj::Time(t)) }
    pub fn is_null(&self) -> bool { matches!(self, V::Null) }
    pub fn is_number(&self) -> bool { matches!(self, V::Byte(_) | V::Short(_) | V::Int(_) | V::Long(_) | V::Float(_) | V::Double(_)) }
    /// Java's name for what this is.
    pub fn class(&self) -> &'static str {
        match self {
            V::Null => "null", V::Bool(_) => "java.lang.Boolean", V::Byte(_) => "java.lang.Byte", V::Short(_) => "java.lang.Short", V::Char(_) => "java.lang.Character", V::Int(_) => "java.lang.Integer", V::Long(_) => "java.lang.Long",
            V::Float(_) => "java.lang.Float", V::Double(_) => "java.lang.Double", V::Str(_) => "java.lang.String",
            V::List(l) => match &l.of { None => "java.util.ArrayList", Some(_) => "def[]" },
            V::Map(m) => match m.order { Order::Hash => "java.util.HashMap", Order::Linked => "java.util.LinkedHashMap", Order::Sorted => "java.util.TreeMap", Order::Record => "org.elasticsearch.ingest.IngestCtxMap" },
            V::Set(m) => match m.order { Order::Hash => "java.util.HashSet", Order::Linked => "java.util.LinkedHashSet", Order::Sorted => "java.util.TreeSet", Order::Record => "java.util.Set" },
            V::Obj(o) => match &**o {
                Obj::Builder(_) => "java.lang.StringBuilder", Obj::Term(_) => "org.apache.lucene.analysis.tokenattributes.PackedTokenAttributeImpl", Obj::Pattern(..) => "java.util.regex.Pattern", Obj::Matcher(_) => "java.util.regex.Matcher", Obj::Fun(_) => "lambda", Obj::Iter(_) => "java.util.Iterator", Obj::Entry(..) => "java.util.Map$Entry",
                Obj::Stream(_) => "java.util.stream.Stream", Obj::Optional(_) => "java.util.Optional", Obj::Collector(_) => "java.util.stream.Collector", Obj::Stats(_) => "java.util.DoubleSummaryStatistics", Obj::Time(t) => t.class(),
                Obj::Point(_) => "org.elasticsearch.common.geo.GeoPoint", Obj::Big(_) => "java.math.BigInteger", Obj::Error(e) => e.class, Obj::Thing(t) => t.class(),
            },
        }
    }
    /// The class a method was asked for of. Lists with a number of their own kind in them, for one, are arrays.
    pub fn wrong<T>(&self, to: &str) -> Run<T> { thrown("ClassCastException", format!("Cannot cast {} to {to}", self.class())) }

    // ---- as numbers -------------------------------------------------------------------------------------------------
    pub fn double(&self) -> Run<f64> { Ok(match self { V::Byte(n) => f64::from(*n), V::Short(n) => f64::from(*n), V::Char(n) => f64::from(*n), V::Int(n) => f64::from(*n), V::Long(n) => *n as f64, V::Float(n) => f64::from(*n), V::Double(n) => *n, V::Obj(o) if let Obj::Big(n) = &**o => *n as f64, V::Null => return nothing("doubleValue"), v => return v.wrong("java.lang.Number") }) }
    /// Cut off as Java does it, for those that don't fit.
    pub fn long(&self) -> Run<i64> { Ok(match self { V::Byte(n) => i64::from(*n), V::Short(n) => i64::from(*n), V::Char(n) => i64::from(*n), V::Int(n) => i64::from(*n), V::Long(n) => *n, V::Float(n) => *n as i64, V::Double(n) => *n as i64, V::Obj(o) if let Obj::Big(n) = &**o => *n as i64, V::Null => return nothing("longValue"), v => return v.wrong("java.lang.Number") }) }
    pub fn int(&self) -> Run<i32> { Ok(match self { V::Float(n) => *n as i32, V::Double(n) => *n as i32, v => v.long()? as i32 }) }
    pub fn bool(&self) -> Run<bool> { match self { V::Bool(b) => Ok(*b), V::Null => nothing("booleanValue"), v => v.wrong("java.lang.Boolean") } }
    /// A string as it is, for methods that take nothing else.
    pub fn str(&self) -> Run<Arc<str>> { match self { V::Str(s) => Ok(s.clone()), V::Null => thrown("NullPointerException", "null"), V::Obj(o) if matches!(**o, Obj::Builder(_) | Obj::Term(_)) => Ok(self.to_string().into()), v => v.wrong("java.lang.String") } }
    /// How wide a number is: 0 for an int and less, then long, float and double.
    fn width(&self) -> Option<u8> { Some(match self { V::Byte(_) | V::Short(_) | V::Char(_) | V::Int(_) => 0, V::Long(_) => 1, V::Float(_) => 2, V::Double(_) => 3, _ => return None }) }
    /// A number of a class of its own is calculated with as an int, however large it is.
    pub fn as_int(&self) -> Option<V> { match self { V::Obj(o) if let Obj::Thing(t) = &**o => t.whole().map(|n| V::Int(n as i32)), _ => None } }
    /// The width that two of them are calculated with.
    #[inline] pub fn widths(a: &V, b: &V) -> Option<u8> { Some(a.width()?.max(b.width()?)) }

    // ---- as Java's objects ------------------------------------------------------------------------------------------
    /// `a.equals(b)`: an int is never equal to a long.
    pub fn equals(&self, o: &V) -> bool {
        let down = |f: &dyn Fn() -> bool| Down::new().is_some_and(|_down| f());
        match (self, o) {
            (V::Null, V::Null) => true,
            (V::Bool(a), V::Bool(b)) => a == b, (V::Byte(a), V::Byte(b)) => a == b, (V::Short(a), V::Short(b)) => a == b, (V::Char(a), V::Char(b)) => a == b, (V::Int(a), V::Int(b)) => a == b, (V::Long(a), V::Long(b)) => a == b,
            (V::Float(a), V::Float(b)) => a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan(), (V::Double(a), V::Double(b)) => a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan(), (V::Str(a), V::Str(b)) => a == b,
            (V::List(a), V::List(b)) => Rc::ptr_eq(a, b) || a.of.is_none() && b.of.is_none() && down(&|| { let (a, b) = (a.all.borrow(), b.all.borrow()); a.len() == b.len() && a.iter().zip(&*b).all(|(a, b)| a.equals(b)) }),
            (V::Map(a), V::Map(b)) => Rc::ptr_eq(a, b) || a.len() == b.len() && down(&|| a.all.borrow().iter().all(|(k, v)| b.all.borrow().get(k).is_some_and(|w| v.equals(w)))),
            (V::Set(a), V::Set(b)) => Rc::ptr_eq(a, b) || a.len() == b.len() && down(&|| a.all.borrow().keys().all(|k| b.all.borrow().contains_key(k))),
            (V::Obj(a), V::Obj(b)) => Rc::ptr_eq(a, b) || down(&|| match (&**a, &**b) {
                (Obj::Time(a), Obj::Time(b)) => a.equals(b), (Obj::Big(a), Obj::Big(b)) => a == b, (Obj::Optional(a), Obj::Optional(b)) => match (a, b) { (Some(a), Some(b)) => a.equals(b), (None, None) => true, _ => false },
                (Obj::Point(a), Obj::Point(b)) => a.lat == b.lat && a.lon == b.lon, (Obj::Entry(k, v, _), Obj::Entry(l, w, _)) => k.equals(l) && v.borrow().equals(&w.borrow()), _ => false,
            }),
            (V::Obj(a), b @ V::List(_)) | (b @ V::List(_), V::Obj(a)) => if let Obj::Thing(t) = &**a && let Some(Ok(all)) = t.items() { List::new(all).equals(b) } else { false },
            _ => false,
        }
    }
    /// `a == b`: numbers by what they are.
    pub fn same(&self, o: &V) -> bool {
        match V::widths(self, o) { Some(0 | 1) => self.long() == o.long(), Some(2) => self.double().map(|n| n as f32) == o.double().map(|n| n as f32), Some(_) => self.double() == o.double(), None => match (self.as_int(), o.as_int()) { (None, None) => self.equals(o), (a, b) => a.as_ref().unwrap_or(self).same(b.as_ref().unwrap_or(o)) } }
    }
    pub fn hash(&self) -> i32 {
        let long = |n: i64| (n ^ (n as u64 >> 32) as i64) as i32;
        let _down = if self.holds() { let down = Down::new(); if down.is_none() { return 0 } down } else { None };
        match self {
            V::Null => 0, V::Bool(b) => if *b { 1231 } else { 1237 }, V::Byte(n) => i32::from(*n), V::Short(n) => i32::from(*n), V::Char(n) => i32::from(*n), V::Int(n) => *n, V::Long(n) => long(*n),
            V::Float(n) => if n.is_nan() { 0x7fc0_0000 } else { n.to_bits() as i32 }, V::Double(n) => long(if n.is_nan() { 0x7ff8 << 48 } else { n.to_bits() as i64 }), V::Str(s) => crate::score::java_hash(s),
            V::List(l) => l.all.borrow().iter().fold(1i32, |h, v| h.wrapping_mul(31).wrapping_add(v.hash())),
            V::Map(m) => m.all.borrow().iter().fold(0i32, |h, (k, v)| h.wrapping_add(k.1 ^ v.hash())),
            V::Set(m) => m.all.borrow().keys().fold(0i32, |h, k| h.wrapping_add(k.0.hash())),
            V::Obj(o) => match &**o { Obj::Entry(k, v, _) => k.hash() ^ v.borrow().hash(), Obj::Time(t) => crate::score::java_hash(&t.text()), Obj::Big(n) => long(*n as i64), Obj::Optional(v) => v.as_ref().map_or(0, V::hash), o => std::ptr::from_ref(o).addr() as i32 },
        }
    }
    /// What `for` goes through, or a stream is made of.
    pub fn items(&self) -> Run<Vec<V>> {
        match self {
            V::List(l) => { l.whole()?; limits::room(l.all.borrow().len() * std::mem::size_of::<V>())?; Ok(l.all.borrow().clone()) }
            V::Set(m) => Ok(m.keys()),
            V::Obj(o) if let Obj::Thing(t) = &**o && let Some(all) = t.items().or_else(|| t.loops()) => all,
            V::Obj(o) if let Obj::Iter(all) = &**o => { let (mut all, mut out) = (all.borrow_mut(), vec![]); while all.more() { out.push(all.next()?) } Ok(out) }
            V::Null => nothing("iterator"),
            v => argument(format!("Cannot iterate over [{}]", v.class())),
        }
    }

    // ---- to and from JSON -------------------------------------------------------------------------------------------
    /// The objects in a record are in the order they were sent in, those in [params] aren't.
    pub fn of(v: &Value, order: Order) -> V {
        match v {
            Value::Null => V::Null, Value::Bool(b) => V::Bool(*b), Value::String(s) => V::text(s),
            Value::Number(n) => match n.as_i64() { Some(i) => i32::try_from(i).map_or(V::Long(i), V::Int), None => match n.as_u64() { Some(u) => V::obj(Obj::Big(i128::from(u))), None => V::Double(n.as_f64().unwrap_or(f64::NAN)) } },
            Value::Array(a) => List::new(a.iter().map(|v| V::of(v, order)).collect()),
            Value::Object(o) => V::Map(Dict::filled(order, o.iter().map(|(k, v)| (V::text(k), V::of(v, order))))),
        }
    }
    /// What this is in an answer, or in a record.
    pub fn json(&self) -> Run<Value> {
        let _down = if self.holds() { let down = Down::new(); if down.is_none() { return argument("Iterable object is self-referencing itself, or has too many things inside each other") } down } else { None };
        let float = |n: f64| match Number::from_f64(n) { Some(n) => Value::Number(n), None => Value::String(java_number(n)) };
        Ok(match self {
            V::Null => Value::Null, V::Bool(b) => Value::Bool(*b), V::Char(_) => Value::String(self.to_string()), V::Str(s) => Value::String(s.to_string()),
            V::Byte(_) | V::Short(_) | V::Int(_) | V::Long(_) => Value::from(self.long()?),
            V::Float(n) => if n.is_finite() { crate::fields::single(*n) } else { Value::String(java_single(*n)) }, V::Double(n) => float(*n),
            V::List(l) => Value::Array(l.all.borrow().iter().map(V::json).collect::<Run<_>>()?),
            V::Set(m) => Value::Array(m.keys().iter().map(V::json).collect::<Run<_>>()?),
            V::Map(m) => { let mut out = Map::new(); for (k, v) in m.pairs() { out.insert(k.to_string(), v.json()?); } Value::Object(out) }
            V::Obj(o) => match &**o {
                Obj::Big(n) => match u64::try_from(*n) { Ok(n) => Value::from(n), Err(_) => match i64::try_from(*n) { Ok(n) => Value::from(n), Err(_) => return argument("a number is too large for JSON") } },
                Obj::Time(t) if t.written() => t.json(), Obj::Point(p) => serde_json::json!({"lat": p.lat, "lon": p.lon}),
                Obj::Thing(t) if let Some(v) = t.json() => v,
                Obj::Thing(t) if let Some(all) = t.items() => Value::Array(all?.iter().map(V::json).collect::<Run<_>>()?),
                _ => return argument(format!("cannot write xcontent for unknown value of type class {}", self.class())),
            },
        })
    }
}
/// The way Java writes something.
impl std::fmt::Display for V {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let list = |f: &mut std::fmt::Formatter<'_>, all: &[V], me: &V| {
            f.write_str("[")?;
            for (i, v) in all.iter().enumerate() { if !limits::fits(0) { break } if i > 0 { f.write_str(", ")? } if v.is(me) { f.write_str("(this Collection)")? } else { write!(f, "{v}")? } }
            f.write_str("]")
        };
        let _down = if self.holds() { let down = Down::new(); if down.is_none() { return f.write_str("...") } down } else { None };
        match self {
            V::Null => f.write_str("null"), V::Bool(b) => write!(f, "{b}"), V::Byte(n) => write!(f, "{n}"), V::Short(n) => write!(f, "{n}"), V::Int(n) => write!(f, "{n}"), V::Long(n) => write!(f, "{n}"),
            V::Char(c) => f.write_str(&String::from_utf16_lossy(&[*c])), V::Float(n) => f.write_str(&java_single(*n)), V::Double(n) => f.write_str(&java_number(*n)), V::Str(s) => f.write_str(s),
            V::List(l) if l.of.is_some() => write!(f, "{}@{:x}", super::Ty::Array(Box::new(l.of.clone().expect("just looked"))).code(), Rc::as_ptr(l).addr() as u32),
            V::List(l) => list(f, &l.all.borrow(), self),
            V::Set(m) => list(f, &m.keys(), self),
            V::Map(m) => { f.write_str("{")?; for (i, (k, v)) in m.pairs().iter().enumerate() { if !limits::fits(0) { break } if i > 0 { f.write_str(", ")? } if v.is(self) { write!(f, "{k}=(this Map)")? } else { write!(f, "{k}={v}")? } } f.write_str("}") }
            V::Obj(o) => match &**o {
                Obj::Builder(s) => f.write_str(&s.borrow()), Obj::Term(s) => f.write_str(s), Obj::Pattern(_, s) => f.write_str(s), Obj::Entry(k, v, _) => write!(f, "{k}={}", v.borrow()), Obj::Optional(None) => f.write_str("Optional.empty"), Obj::Optional(Some(v)) => write!(f, "Optional[{v}]"),
                Obj::Time(t) => f.write_str(&t.text()), Obj::Point(p) => write!(f, "{}, {}", java_number(p.lat), java_number(p.lon)), Obj::Big(n) => write!(f, "{n}"), Obj::Error(e) => write!(f, "{}: {}", super::full_name(e.class), e.why),
                Obj::Thing(t) => match t.items() { Some(Ok(all)) => list(f, &all, self), _ => f.write_str(&t.text()) },
                Obj::Stats(s) => f.write_str(&s.text()), o => write!(f, "{}@{:x}", self.class(), std::ptr::from_ref(o).addr() as u32),
            },
        }
    }
}
impl V {
    /// `a === b`, for what isn't a number.
    pub fn is(&self, o: &V) -> bool { match (self, o) { (V::List(a), V::List(b)) => Rc::ptr_eq(a, b), (V::Map(a), V::Map(b)) | (V::Set(a), V::Set(b)) => Rc::ptr_eq(a, b), (V::Obj(a), V::Obj(b)) => Rc::ptr_eq(a, b), (V::Str(a), V::Str(b)) => Arc::ptr_eq(a, b), (V::Null, V::Null) => true, (V::Bool(a), V::Bool(b)) => a == b, _ => false } }
}

/// `a.compareTo(b)`.
pub fn compare(a: &V, b: &V) -> Run<std::cmp::Ordering> {
    let same = a.class() == b.class();
    Ok(match (a, b) {
        (V::Null, _) | (_, V::Null) => return thrown("NullPointerException", "Cannot invoke \"java.lang.Comparable.compareTo(Object)\" because \"a\" is null"),
        (V::Str(a), V::Str(b)) => if a.is_ascii() && b.is_ascii() { a.cmp(b) } else { a.encode_utf16().cmp(b.encode_utf16()) },
        (V::Bool(a), V::Bool(b)) => a.cmp(b), (V::Char(a), V::Char(b)) => a.cmp(b),
        (V::Double(a), V::Double(b)) => java_order(*a, *b), (V::Float(a), V::Float(b)) => java_order(f64::from(*a), f64::from(*b)),
        _ if same && a.is_number() => a.long()?.cmp(&b.long()?),
        (V::Obj(x), V::Obj(y)) => match (&**x, &**y) { (Obj::Big(x), Obj::Big(y)) => x.cmp(y), (Obj::Time(x), Obj::Time(y)) if let Some(o) = x.compare(y) => o, _ => return thrown("ClassCastException", format!("class {} cannot be cast to class java.lang.Comparable", a.class())) },
        _ => return thrown("ClassCastException", format!("class {} cannot be cast to class {}", b.class(), a.class())),
    })
}
/// `Double.compare`, for which NaN is the largest.
pub fn java_order(a: f64, b: f64) -> std::cmp::Ordering { if a.is_nan() || b.is_nan() { a.is_nan().cmp(&b.is_nan()) } else { a.total_cmp(&b) } }
