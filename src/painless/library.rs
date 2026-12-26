//! The methods of Java's classes, and those that Painless adds to them.
use super::changes::{Going, all_of};
use super::limits;
use super::run::{Machine, cast};
use super::time;
use super::value::*;
use super::{Ty, full_name, is_a};
use crate::analysis::java::{Groups, Pattern, Replacement};
use crate::geo::Point;
use crate::numbers::java_number;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use sha2::Digest;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

/// Something that can be called: a function of the script, or one of Java's.
pub enum Fun { Own(usize, Vec<(usize, V)>), Ref(String, String), Bound(V, String), Natural, Turned(Option<V>), By(V, Option<V>), Then(V, V), EntryKey(Option<V>), EntryValue(Option<V>), Same, Tests(Arc<Pattern>) }
/// Going through the matches of a regex.
pub struct Matching { p: Arc<Pattern>, name: String, text: Arc<str>, at: usize, now: Option<Groups> }
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Of { Any, Int, Long, Double }
pub struct Stream { of: Of, all: Vec<V> }
impl Stream { pub fn each(&self) -> &[V] { &self.all } pub fn all(self) -> Vec<V> { self.all } }
#[derive(Clone)]
pub enum Collector { List, Set, Into(V), Join(String, String, String), Count, Sum(Of, V), Average(V), Stats(Of, V), Best(V, bool), Map(V, V, Option<V>, Option<V>), Group(V, Option<V>, Box<Collector>), Parts(V, Box<Collector>), Of(V, Box<Collector>), Then(Box<Collector>, V), Reduce(Option<V>, Option<V>, V) }
impl Collector { fn deep(&self) -> usize { let (mut n, mut c) = (0, self); while let Collector::Group(_, _, d) | Collector::Parts(_, d) | Collector::Of(_, d) | Collector::Then(d, _) = c { n += 1; c = d } n } }
#[derive(Clone)]
pub struct Stats { of: Of, n: i64, sum: f64, low: f64, high: f64 }
impl Stats { pub fn text(&self) -> String { format!("{}SummaryStatistics", match self.of { Of::Int => "Int", Of::Long => "Long", _ => "Double" }) } }

/// What one more in a list takes.
const EACH: usize = std::mem::size_of::<V>();
/// Whether one of them is equal to this.
fn among(all: &[V], v: &V) -> bool { for w in all { if !limits::going() { return false } if w.equals(v) { return true } } false }
/// All of them as one text.
fn joined(all: &[V], by: &str) -> Run<String> {
    let mut out = String::new();
    for (i, v) in all.iter().enumerate() { limits::room(by.len())?; if i > 0 { out.push_str(by) } match v { V::Str(s) => { limits::room(s.len())?; out.push_str(s) } v => out.push_str(&v.to_string()) } }
    Ok(out)
}
fn missing<T>(v: &V, name: &str, n: usize) -> Run<T> { if super::methods::find(v.class(), name, n).is_some() { return super::value::unsupported(format!("the method [{name}] of [{}] in scripts", v.class())) } argument(format!("dynamic method [{}, {name}/{n}] not found", v.class())) }
fn outside<T>(i: i64, n: usize) -> Run<T> { thrown("IndexOutOfBoundsException", format!("Index {i} out of bounds for length {n}")) }
use super::methods::capital;

// ---- fields, and what's at a place ------------------------------------------------------------------------------------
pub fn field(m: &Machine, of: &V, name: &str) -> Run<V> {
    match of {
        V::Null => nothing(name),
        V::Map(d) => Ok(if name == "empty" { V::Bool(d.len() == 0) } else { d.named(name).unwrap_or(V::Null) }),
        V::List(l) if name == "length" => Ok(V::Int(l.all.borrow().len() as i32)),
        V::List(_) if name.as_bytes().first().is_some_and(u8::is_ascii_digit) => item(of, &V::Int(name.parse().unwrap_or(i32::MAX))),
        V::Obj(o) if let Obj::Thing(t) = &**o && let Some(v) = t.get(name) => v,
        v => {
            for way in ["get", "is"] { match method(m, v, &format!("{way}{}", capital(name)), vec![]) { Err(t) if t.why.starts_with("dynamic method [") => {} done => return done } }
            if let V::List(_) = v { return shortcut(name) }
            argument(format!("dynamic getter [{}, {name}] not found", v.class()))
        }
    }
}
/// A list has no fields, and what it has at a number is found by that.
fn shortcut<T>(name: &str) -> Run<T> { argument(format!("Illegal list shortcut value [{name}].")) }
pub fn set_field(m: &Machine, of: &V, name: &str, v: V) -> Run<()> {
    match of {
        V::Null => nothing(name),
        V::Map(_) => set_item(of, &V::text(name), v),
        V::List(l) if l.of.is_none() && name.as_bytes().first().is_some_and(u8::is_ascii_digit) => set_item(of, &V::Int(name.parse().unwrap_or(i32::MAX)), v),
        V::Obj(o) if let Obj::Thing(t) = &**o && let Some(done) = t.set(name, &v) => done,
        on => match method(m, on, &format!("set{}", capital(name)), vec![v]) { Err(t) if t.why.starts_with("dynamic method [") => if let V::List(_) = on { shortcut(name) } else { argument(format!("dynamic setter [{}, {name}] not found", on.class())) }, done => done.map(|_| ()) },
    }
}
/// Counting from the end when it's negative.
fn place(i: &V, l: &List) -> Run<usize> {
    let (n, len) = (match i { V::Null => return nothing("[]"), i => cast(i.clone(), &Ty::Int, false)?.long()? }, l.all.borrow().len());
    let at = if n < 0 { n + len as i64 } else { n };
    if at < 0 || at >= len as i64 { return if l.of.is_some() { thrown("ArrayIndexOutOfBoundsException", format!("Index {at} out of bounds for length {len}")) } else { outside(at, len) } }
    Ok(at as usize)
}
pub fn item(of: &V, i: &V) -> Run<V> {
    match of {
        V::Null => nothing("[]"),
        V::Map(d) => Ok(d.get(i).unwrap_or(V::Null)),
        V::List(l) => { let at = place(i, l)?; Ok(l.all.borrow()[at].clone()) }
        V::Obj(o) if let Obj::Thing(t) = &**o => match t.call("[]", std::slice::from_ref(i)) { Some(v) => v, None => argument(format!("Attempting to address a non-array-like type [{}] as an array.", of.class())) },
        v => argument(format!("Attempting to address a non-array-like type [{}] as an array.", v.class())),
    }
}
pub fn set_item(of: &V, i: &V, v: V) -> Run<()> {
    match of {
        V::Null => nothing("[]"),
        V::Map(d) => d.write(i.clone(), v).map(|_| ()),
        V::List(l) => { l.own()?; let at = place(i, l)?; let v = match &l.of { Some(ty) => cast(v, ty, false)?, None => v }; limits::put_in(l, &v); l.all.borrow_mut()[at] = v; Ok(()) }
        v => argument(format!("Attempting to address a non-array-like type [{}] as an array.", v.class())),
    }
}

// ---- what's static ----------------------------------------------------------------------------------------------------
pub fn constant(class: &str, name: &str) -> Option<V> {
    Some(match (class, name) {
        ("Integer", "MAX_VALUE") => V::Int(i32::MAX), ("Integer", "MIN_VALUE") => V::Int(i32::MIN), ("Long", "MAX_VALUE") => V::Long(i64::MAX), ("Long", "MIN_VALUE") => V::Long(i64::MIN), ("Integer", "SIZE") => V::Int(32), ("Integer", "BYTES") => V::Int(4), ("Long", "SIZE") => V::Int(64), ("Long", "BYTES") => V::Int(8),
        ("Short", "MAX_VALUE") => V::Short(i16::MAX), ("Short", "MIN_VALUE") => V::Short(i16::MIN), ("Byte", "MAX_VALUE") => V::Byte(i8::MAX), ("Byte", "MIN_VALUE") => V::Byte(i8::MIN),
        ("Double", "MAX_VALUE") => V::Double(f64::MAX), ("Double", "MIN_VALUE") => V::Double(f64::from_bits(1)), ("Double", "NaN") => V::Double(f64::NAN), ("Double", "POSITIVE_INFINITY") => V::Double(f64::INFINITY), ("Double", "NEGATIVE_INFINITY") => V::Double(f64::NEG_INFINITY), ("Double", "MIN_NORMAL") => V::Double(f64::MIN_POSITIVE),
        ("Float", "MAX_VALUE") => V::Float(f32::MAX), ("Float", "MIN_VALUE") => V::Float(f32::from_bits(1)), ("Float", "NaN") => V::Float(f32::NAN), ("Float", "POSITIVE_INFINITY") => V::Float(f32::INFINITY), ("Float", "NEGATIVE_INFINITY") => V::Float(f32::NEG_INFINITY),
        ("Math" | "StrictMath", "PI") => V::Double(std::f64::consts::PI), ("Math" | "StrictMath", "E") => V::Double(std::f64::consts::E), ("Boolean", "TRUE") => V::Bool(true), ("Boolean", "FALSE") => V::Bool(false), ("Character", "MAX_VALUE") => V::Char(u16::MAX), ("Character", "MIN_VALUE") => V::Char(0),
        ("Collections", "EMPTY_LIST") => List::fixed(vec![]), ("Collections", "EMPTY_MAP") => V::Map(Dict::fixed(Order::Hash, vec![])),
        ("BigInteger", "ZERO") => V::obj(Obj::Big(0)), ("BigInteger", "ONE") => V::obj(Obj::Big(1)), ("BigInteger", "TEN") => V::obj(Obj::Big(10)),
        _ => return time::constant(class, name),
    })
}
/// The names of the static methods there are, and how many arguments they take.
const STATIC: [(&str, &[(&str, &[usize])]); 28] = [
    ("Math", &[("abs", &[1]), ("acos", &[1]), ("asin", &[1]), ("atan", &[1]), ("atan2", &[2]), ("cbrt", &[1]), ("ceil", &[1]), ("copySign", &[2]), ("cos", &[1]), ("cosh", &[1]), ("exp", &[1]), ("expm1", &[1]), ("floor", &[1]), ("hypot", &[2]), ("log", &[1]), ("log10", &[1]), ("log1p", &[1]), ("max", &[2]), ("min", &[2]), ("nextUp", &[1]), ("nextDown", &[1]), ("pow", &[2]), ("random", &[0]), ("rint", &[1]), ("round", &[1]), ("signum", &[1]), ("sin", &[1]), ("sinh", &[1]), ("sqrt", &[1]), ("tan", &[1]), ("tanh", &[1]), ("toDegrees", &[1]), ("toRadians", &[1])]),
    ("Integer", &[("bitCount", &[1]), ("compare", &[2]), ("compareUnsigned", &[2]), ("divideUnsigned", &[2]), ("remainderUnsigned", &[2]), ("hashCode", &[1]), ("highestOneBit", &[1]), ("lowestOneBit", &[1]), ("max", &[2]), ("min", &[2]), ("numberOfLeadingZeros", &[1]), ("numberOfTrailingZeros", &[1]), ("parseInt", &[1, 2]), ("reverse", &[1]), ("reverseBytes", &[1]), ("rotateLeft", &[2]), ("rotateRight", &[2]), ("signum", &[1]), ("toBinaryString", &[1]), ("toHexString", &[1]), ("toOctalString", &[1]), ("toString", &[1, 2]), ("toUnsignedLong", &[1]), ("toUnsignedString", &[1]), ("valueOf", &[1, 2])]),
    ("Long", &[("bitCount", &[1]), ("compare", &[2]), ("compareUnsigned", &[2]), ("divideUnsigned", &[2]), ("remainderUnsigned", &[2]), ("hashCode", &[1]), ("highestOneBit", &[1]), ("lowestOneBit", &[1]), ("max", &[2]), ("min", &[2]), ("numberOfLeadingZeros", &[1]), ("numberOfTrailingZeros", &[1]), ("parseLong", &[1, 2]), ("reverse", &[1]), ("reverseBytes", &[1]), ("rotateLeft", &[2]), ("rotateRight", &[2]), ("signum", &[1]), ("sum", &[2]), ("toBinaryString", &[1]), ("toHexString", &[1]), ("toOctalString", &[1]), ("toString", &[1, 2]), ("toUnsignedString", &[1]), ("valueOf", &[1, 2])]),
    ("Double", &[("compare", &[2]), ("doubleToLongBits", &[1]), ("longBitsToDouble", &[1]), ("hashCode", &[1]), ("isFinite", &[1]), ("isInfinite", &[1]), ("isNaN", &[1]), ("max", &[2]), ("min", &[2]), ("parseDouble", &[1]), ("sum", &[2]), ("toString", &[1]), ("valueOf", &[1])]),
    ("Float", &[("compare", &[2]), ("hashCode", &[1]), ("isFinite", &[1]), ("isInfinite", &[1]), ("isNaN", &[1]), ("parseFloat", &[1]), ("max", &[2]), ("min", &[2]), ("sum", &[2]), ("toString", &[1]), ("valueOf", &[1])]),
    ("Short", &[("compare", &[2]), ("hashCode", &[1]), ("toString", &[1]), ("parseShort", &[1])]), ("Byte", &[("compare", &[2]), ("hashCode", &[1]), ("toString", &[1]), ("parseByte", &[1])]),
    ("Boolean", &[("compare", &[2]), ("hashCode", &[1]), ("logicalAnd", &[2]), ("logicalOr", &[2]), ("logicalXor", &[2]), ("parseBoolean", &[1]), ("toString", &[1]), ("valueOf", &[1])]),
    ("Character", &[("compare", &[2]), ("hashCode", &[1]), ("isAlphabetic", &[1]), ("isDigit", &[1]), ("isLetter", &[1]), ("isLetterOrDigit", &[1]), ("isLowerCase", &[1]), ("isUpperCase", &[1]), ("isWhitespace", &[1]), ("isSpaceChar", &[1]), ("getNumericValue", &[1]), ("digit", &[2]), ("toLowerCase", &[1]), ("toUpperCase", &[1]), ("toString", &[1]), ("valueOf", &[1])]),
    ("String", &[("format", &[2, 3]), ("join", &[2]), ("valueOf", &[1]), ("copyValueOf", &[1])]), ("System", &[("currentTimeMillis", &[0]), ("nanoTime", &[0])]),
    ("Objects", &[("equals", &[2]), ("hashCode", &[1]), ("hash", &[1]), ("isNull", &[1]), ("nonNull", &[1]), ("requireNonNull", &[1, 2]), ("toString", &[1, 2]), ("compare", &[3])]),
    ("Collections", &[("sort", &[1, 2]), ("reverse", &[1]), ("max", &[1, 2]), ("min", &[1, 2]), ("frequency", &[2]), ("emptyList", &[0]), ("emptyMap", &[0]), ("emptySet", &[0]), ("singletonList", &[1]), ("singleton", &[1]), ("singletonMap", &[2]), ("unmodifiableList", &[1]), ("unmodifiableMap", &[1]), ("unmodifiableSet", &[1]), ("unmodifiableCollection", &[1]), ("reverseOrder", &[0, 1]), ("addAll", &[2]), ("swap", &[3]), ("nCopies", &[2]), ("disjoint", &[2]), ("fill", &[2]), ("binarySearch", &[2, 3]), ("rotate", &[2])]),
    ("Arrays", &[("asList", &[1]), ("deepToString", &[1]), ("deepEquals", &[2]), ("deepHashCode", &[1])]), ("Pattern", &[("quote", &[1])]), ("Matcher", &[("quoteReplacement", &[1])]), ("Map.Entry", &[("comparingByKey", &[0, 1]), ("comparingByValue", &[0, 1])]),
    ("Comparator", &[("comparing", &[1, 2]), ("comparingInt", &[1]), ("comparingLong", &[1]), ("comparingDouble", &[1]), ("naturalOrder", &[0]), ("reverseOrder", &[0])]),
    ("Optional", &[("empty", &[0]), ("of", &[1]), ("ofNullable", &[1])]), ("Function", &[("identity", &[0])]), ("Stream", &[("of", &[1]), ("empty", &[0]), ("concat", &[2])]), ("IntStream", &[("range", &[2]), ("rangeClosed", &[2]), ("of", &[1]), ("empty", &[0]), ("concat", &[2])]), ("LongStream", &[("range", &[2]), ("rangeClosed", &[2]), ("of", &[1]), ("empty", &[0]), ("concat", &[2])]), ("DoubleStream", &[("of", &[1]), ("empty", &[0]), ("concat", &[2])]),
    ("Collectors", &[("toList", &[0]), ("toSet", &[0]), ("toCollection", &[1]), ("joining", &[0, 1, 3]), ("counting", &[0]), ("summingInt", &[1]), ("summingLong", &[1]), ("summingDouble", &[1]), ("averagingInt", &[1]), ("averagingLong", &[1]), ("averagingDouble", &[1]), ("summarizingInt", &[1]), ("summarizingLong", &[1]), ("summarizingDouble", &[1]), ("maxBy", &[1]), ("minBy", &[1]), ("toMap", &[2, 3, 4]), ("groupingBy", &[1, 2, 3]), ("partitioningBy", &[1, 2]), ("mapping", &[2]), ("collectingAndThen", &[2]), ("reducing", &[1, 2, 3])]),
    ("BigInteger", &[("valueOf", &[1])]), ("MovingFunctions", &[("max", &[1]), ("min", &[1]), ("sum", &[1]), ("stdDev", &[2]), ("unweightedAvg", &[1]), ("linearWeightedAvg", &[1]), ("ewma", &[2]), ("holt", &[3]), ("holtWinters", &[6])]),
    ("Processors", &[("bytes", &[1]), ("lowercase", &[1]), ("uppercase", &[1]), ("json", &[1, 2]), ("urlDecode", &[1]), ("uriParts", &[1]), ("communityId", &[1, 7, 8, 9]), ("networkDirection", &[3]), ("registeredDomain", &[1])]),
];
pub fn is_static(class: &str, name: &str, n: usize) -> bool {
    let class = if class == "StrictMath" { "Math" } else { class };
    STATIC.iter().find(|c| c.0 == class).map_or_else(|| time::has_static(class, name, n), |c| c.1.iter().any(|m| m.0 == name && m.1.contains(&n)))
}
pub fn is_new(class: &str, n: usize) -> bool {
    match class { "ArrayList" | "HashMap" | "LinkedHashMap" | "HashSet" | "LinkedHashSet" | "LinkedList" | "StringBuilder" | "StringBuffer" => n < 2, "String" | "Object" | "TreeMap" | "TreeSet" => n == 0, "BigInteger" | "CIDR" | "IPAddress" => n == 1, "GeoPoint" => n == 0 || n == 2, c => is_a(c, "Exception") && n < 2 }
}
pub fn new(m: &Machine, class: &str, args: Vec<V>) -> Run<V> {
    let from = args.first().map(pairs_or_items).transpose()?;
    let of = |order| -> Run<V> { Ok(V::Map(match &args[..] { [V::Map(d)] => if order == Order::Hash { Dict::sized(order, d.pairs()) } else { Dict::filled(order, d.pairs()) }, [] => Rc::new(Dict::of(order)), _ => return args[0].wrong("java.util.Map") })) };
    let _ = m;
    Ok(match class {
        "ArrayList" | "LinkedList" => List::new(from.unwrap_or_default()),
        "HashMap" => of(Order::Hash)?, "LinkedHashMap" => of(Order::Linked)?, "TreeMap" => of(Order::Sorted)?,
        "HashSet" => { let all = from.unwrap_or_default(); if all.len() > 11 { V::Set(Dict::sized(Order::Hash, all.into_iter().map(|k| (k, V::Null)).collect())) } else { Dict::set(Order::Hash, all) } }
        "LinkedHashSet" => Dict::set(Order::Linked, from.unwrap_or_default()), "TreeSet" => Dict::set(Order::Sorted, from.unwrap_or_default()),
        "StringBuilder" | "StringBuffer" => V::obj(Obj::Builder(RefCell::new(args.first().map_or_else(String::new, V::to_string)))),
        "String" => V::text(""), "Object" => V::obj(Obj::Optional(None)),
        "BigInteger" => V::obj(Obj::Big(args[0].str()?.parse().or_else(|_| thrown("NumberFormatException", format!("For input string: \"{}\"", args[0])))?)),
        "GeoPoint" => V::obj(Obj::Point(if args.is_empty() { Point { lat: 0.0, lon: 0.0 } } else { Point { lat: args[0].double()?, lon: args[1].double()? } })),
        "CIDR" => { let (low, high) = crate::ip::network(&args[0].str()?).or_else(|e| argument(e.reason))?; V::thing(Cidr(low, high)) }
        "IPAddress" => V::thing(Ip(crate::ip::parse(&args[0].str()?).or_else(|e| argument(e.reason))?)),
        c if is_a(c, "Exception") => V::obj(Obj::Error(Thrown { class: super::class_named(c).unwrap_or("Exception"), why: args.first().map_or_else(|| "null".into(), V::to_string) })),
        c => return argument(format!("constructor [{}, <init>/{}] not found", full_name(c), args.len())),
    })
}
fn pairs_or_items(v: &V) -> Run<Vec<V>> { match v { V::List(_) | V::Set(_) => v.items(), V::Obj(o) if matches!(**o, Obj::Thing(_)) => v.items(), _ => Ok(vec![]) } }
struct Cidr(u128, u128);
impl Thing for Cidr {
    fn class(&self) -> &'static str { "org.elasticsearch.painless.api.CIDR" }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> { match (name, args) { ("contains", [V::Null]) => Some(Ok(V::Bool(false))), ("contains", [a]) => Some(a.str().and_then(|s| if s.is_empty() { Ok(V::Bool(false)) } else { crate::ip::parse(&s).map(|a| V::Bool((self.0..=self.1).contains(&a))).or_else(|e| argument(e.reason)) })), _ => None } }
}
pub struct Ip(pub u128);
impl Thing for Ip {
    fn class(&self) -> &'static str { "org.elasticsearch.script.field.IPAddress" }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> { let four = !crate::ip::show(self.0).contains(':'); match (name, args) { ("isV4", []) => Some(Ok(V::Bool(four))), ("isV6", []) => Some(Ok(V::Bool(!four))), _ => None } }
    fn text(&self) -> String { crate::ip::show(self.0) }
    fn json(&self) -> Option<serde_json::Value> { Some(self.text().into()) }
}

fn parsed(s: &str, base: u32, low: i64, high: i64) -> Run<i64> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    match i64::from_str_radix(s, base) { Ok(n) if (low..=high).contains(&n) && !digits.is_empty() => Ok(n), _ => thrown("NumberFormatException", format!("For input string: \"{s}\"{}", if base == 10 { String::new() } else { format!(" under radix {base}") })) }
}
pub fn java_int(s: &str) -> Run<i32> { parsed(s, 10, i32::MIN.into(), i32::MAX.into()).map(|n| n as i32) }
pub fn java_long(s: &str) -> Run<i64> { parsed(s, 10, i64::MIN, i64::MAX) }
pub fn java_double(s: &str) -> Run<f64> { double_of(s) }
pub fn java_float(s: &str) -> Run<f32> { let n = double_of(s)?; Ok(s.trim().parse().unwrap_or(n as f32)) }
/// `0x1f` or `-0x1f`, as a number of so many bits.
pub fn java_hex(s: &str, bits: u32) -> Run<i64> { let (sign, n) = s.strip_prefix('-').map_or(("", s), |n| ("-", n)); let most = i64::MAX >> (64 - bits); parsed(&format!("{sign}{}", n.strip_prefix("0x").unwrap_or(n)), 16, -most - 1, most) }
fn based(n: i64, base: u32) -> String { if base == 10 { return n.to_string() } let mut s = bits(n.unsigned_abs(), base); if n < 0 { s.insert(0, '-') } s }
fn bits(mut n: u64, base: u32) -> String { let mut out = vec![]; loop { out.push(char::from_digit((n % u64::from(base)) as u32, base).unwrap_or('?')); n /= u64::from(base); if n == 0 { break } } out.iter().rev().collect() }
fn double_of(s: &str) -> Run<f64> {
    let text = s.trim();
    let (sign, n) = match text.as_bytes().first() { Some(b'-') => (-1.0, &text[1..]), Some(b'+') => (1.0, &text[1..]), _ => (1.0, text) };
    match n {
        "Infinity" => return Ok(sign * f64::INFINITY),
        "NaN" => return Ok(f64::NAN),
        "" if text.is_empty() => return thrown("NumberFormatException", "empty String"),
        // Java stops at the second point.
        n if n.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').filter(|b| *b == b'.').count() > 1 => return thrown("NumberFormatException", "multiple points"),
        _ => {}
    }
    if n.starts_with(|c: char| c.is_ascii_digit() || c == '.') && let Some(v) = crate::geo::java_double(s) { return Ok(v) }
    thrown("NumberFormatException", format!("For input string: \"{s}\""))
}

/// A static method.
pub fn fixed(m: &Machine, class: &str, name: &str, args: Vec<V>) -> Run<V> {
    limits::step()?;
    let a = |i: usize| &args[i];
    let order = |o: Ordering| V::Int(match o { Ordering::Less => -1, Ordering::Equal => 0, Ordering::Greater => 1 });
    let fun = |f: Fun| Ok(V::obj(Obj::Fun(f)));
    Ok(match (class, name) {
        ("Math" | "StrictMath", "random") => V::Double(chance()),
        ("Math" | "StrictMath", _) => {
            let x = cast(a(0).clone(), &Ty::Double, false)?.double()?;
            let y = || cast(a(1).clone(), &Ty::Double, false)?.double();
            V::Double(match name {
                "abs" => x.abs(), "acos" => x.acos(), "asin" => x.asin(), "atan" => x.atan(), "atan2" => x.atan2(y()?), "cbrt" => x.cbrt(), "ceil" => x.ceil(), "copySign" => x.copysign(y()?), "cos" => x.cos(), "cosh" => x.cosh(), "exp" => x.exp(), "expm1" => x.exp_m1(), "floor" => x.floor(), "hypot" => x.hypot(y()?), "log" => x.ln(), "log10" => x.log10(), "log1p" => x.ln_1p(),
                "max" => { let y = y()?; if x.is_nan() || y.is_nan() { f64::NAN } else if x == 0.0 && y == 0.0 { if x.is_sign_positive() { x } else { y } } else { x.max(y) } }
                "min" => { let y = y()?; if x.is_nan() || y.is_nan() { f64::NAN } else if x == 0.0 && y == 0.0 { if x.is_sign_negative() { x } else { y } } else { x.min(y) } }
                "nextUp" => x.next_up(), "nextDown" => x.next_down(), "pow" => { let y = y()?; if y.is_nan() || x.abs() == 1.0 && y.is_infinite() { f64::NAN } else { x.powf(y) } } "rint" => x.round_ties_even(), "signum" => if x == 0.0 || x.is_nan() { x } else { x.signum() }, "sin" => x.sin(), "sinh" => x.sinh(), "sqrt" => x.sqrt(), "tan" => x.tan(), "tanh" => x.tanh(),
                "toDegrees" => x * (180.0 / std::f64::consts::PI), "toRadians" => x * (std::f64::consts::PI / 180.0),
                _ => return Ok(V::Long(if x.is_nan() { 0 } else { let f = x.floor(); (if x - f >= 0.5 { f + 1.0 } else { f }) as i64 })),
            })
        }
        ("Integer", _) if !["parseInt", "toString", "valueOf"].contains(&name) => {
            let int = |i: usize| -> Run<i32> { cast(a(i).clone(), &Ty::Int, false)?.int() };
            let x = int(0)?;
            match name {
                "bitCount" => V::Int(x.count_ones() as i32), "compare" => order(x.cmp(&int(1)?)), "compareUnsigned" => order((x as u32).cmp(&(int(1)? as u32))), "divideUnsigned" | "remainderUnsigned" => { let y = int(1)? as u32; if y == 0 { return thrown("ArithmeticException", "/ by zero") } V::Int(if name == "divideUnsigned" { x as u32 / y } else { x as u32 % y } as i32) }
                "hashCode" => V::Int(x), "highestOneBit" => V::Int(if x == 0 { 0 } else { (1u32 << (31 - x.leading_zeros())) as i32 }), "lowestOneBit" => V::Int(x & x.wrapping_neg()), "max" => V::Int(x.max(int(1)?)), "min" => V::Int(x.min(int(1)?)), "numberOfLeadingZeros" => V::Int(x.leading_zeros() as i32), "numberOfTrailingZeros" => V::Int(x.trailing_zeros() as i32),
                "reverse" => V::Int(x.reverse_bits()), "reverseBytes" => V::Int(x.swap_bytes()), "rotateLeft" => V::Int(x.rotate_left(int(1)? as u32 & 31)), "rotateRight" => V::Int(x.rotate_right(int(1)? as u32 & 31)), "signum" => V::Int(x.signum()),
                "toBinaryString" => V::text(bits(u64::from(x as u32), 2)), "toHexString" => V::text(bits(u64::from(x as u32), 16)), "toOctalString" => V::text(bits(u64::from(x as u32), 8)), "toUnsignedLong" => V::Long(i64::from(x as u32)), _ => V::text((x as u32).to_string()),
            }
        }
        ("Long", _) if !["parseLong", "toString", "valueOf"].contains(&name) => {
            let long = |i: usize| -> Run<i64> { cast(a(i).clone(), &Ty::Long, false)?.long() };
            let x = long(0)?;
            match name {
                "bitCount" => V::Int(x.count_ones() as i32), "compare" => order(x.cmp(&long(1)?)), "compareUnsigned" => order((x as u64).cmp(&(long(1)? as u64))), "divideUnsigned" | "remainderUnsigned" => { let y = long(1)? as u64; if y == 0 { return thrown("ArithmeticException", "/ by zero") } V::Long(if name == "divideUnsigned" { x as u64 / y } else { x as u64 % y } as i64) }
                "hashCode" => V::Int(V::Long(x).hash()), "highestOneBit" => V::Long(if x == 0 { 0 } else { (1u64 << (63 - x.leading_zeros())) as i64 }), "lowestOneBit" => V::Long(x & x.wrapping_neg()), "max" => V::Long(x.max(long(1)?)), "min" => V::Long(x.min(long(1)?)), "sum" => V::Long(x.wrapping_add(long(1)?)), "numberOfLeadingZeros" => V::Int(x.leading_zeros() as i32), "numberOfTrailingZeros" => V::Int(x.trailing_zeros() as i32),
                "reverse" => V::Long(x.reverse_bits()), "reverseBytes" => V::Long(x.swap_bytes()), "rotateLeft" => V::Long(x.rotate_left(long(1)? as u32 & 63)), "rotateRight" => V::Long(x.rotate_right(long(1)? as u32 & 63)), "signum" => V::Int(x.signum() as i32),
                "toBinaryString" => V::text(bits(x as u64, 2)), "toHexString" => V::text(bits(x as u64, 16)), "toOctalString" => V::text(bits(x as u64, 8)), _ => V::text((x as u64).to_string()),
            }
        }
        ("Integer" | "Long", _) => {
            let base = if args.len() > 1 { a(1).int()? as u32 } else { 10 };
            if !(2..=36).contains(&base) { return thrown("NumberFormatException", format!("radix {base} out of range")) }
            if name == "toString" { return Ok(V::text(based(if class == "Integer" { cast(a(0).clone(), &Ty::Int, false)? } else { cast(a(0).clone(), &Ty::Long, false)? }.long()?, base))) }
            if name == "valueOf" && args.len() == 1 && !matches!(a(0), V::Str(_)) { return cast(a(0).clone(), if class == "Integer" { &Ty::Int } else { &Ty::Long }, false) }
            if a(0).is_null() { return thrown("NumberFormatException", "Cannot parse null string: null") }
            let s = a(0).str()?;
            if class == "Integer" { V::Int(parsed(&s, base, i32::MIN.into(), i32::MAX.into())? as i32) } else { V::Long(parsed(&s, base, i64::MIN, i64::MAX)?) }
        }
        ("Double" | "Float", "parseDouble" | "parseFloat") => { let n = double_of(&a(0).str()?)?; if class == "Float" { V::Float(a(0).str()?.trim().parse().unwrap_or(n as f32)) } else { V::Double(n) } }
        ("Double" | "Float", _) => {
            let single = class == "Float";
            let ty = if single { Ty::Float } else { Ty::Double };
            if name == "longBitsToDouble" { return Ok(V::Double(f64::from_bits(a(0).long()? as u64))) }
            let v = cast(a(0).clone(), &ty, false)?;
            let x = v.double()?;
            let y = || cast(a(1).clone(), &ty, false)?.double();
            let real = |n: f64| if single { V::Float(n as f32) } else { V::Double(n) };
            match name { "compare" => order(java_order(x, y()?)), "doubleToLongBits" => V::Long(x.to_bits() as i64), "hashCode" => V::Int(v.hash()), "isFinite" => V::Bool(x.is_finite()), "isInfinite" => V::Bool(x.is_infinite()), "isNaN" => V::Bool(x.is_nan()), "max" => fixed(m, "Math", "max", vec![V::Double(x), V::Double(y()?)])?.double().map(real)?, "min" => fixed(m, "Math", "min", vec![V::Double(x), V::Double(y()?)])?.double().map(real)?, "sum" => real(x + y()?), "toString" => V::text(v.to_string()), _ => v }
        }
        ("Short", "parseShort") => V::Short(parsed(&a(0).str()?, 10, i16::MIN.into(), i16::MAX.into())? as i16), ("Byte", "parseByte") => V::Byte(parsed(&a(0).str()?, 10, i8::MIN.into(), i8::MAX.into())? as i8),
        ("Short" | "Byte", "compare") => V::Int(a(0).int()? - a(1).int()?), ("Short" | "Byte", "hashCode") => V::Int(a(0).hash()), ("Short" | "Byte", _) => V::text(a(0).to_string()),
        ("Boolean", _) => match name { "parseBoolean" => V::Bool(!a(0).is_null() && a(0).str()?.eq_ignore_ascii_case("true")), "valueOf" if matches!(a(0), V::Str(_)) => V::Bool(a(0).str()?.eq_ignore_ascii_case("true")), "logicalAnd" => V::Bool(a(0).bool()? & a(1).bool()?), "logicalOr" => V::Bool(a(0).bool()? | a(1).bool()?), "logicalXor" => V::Bool(a(0).bool()? ^ a(1).bool()?), "compare" => order(a(0).bool()?.cmp(&a(1).bool()?)), "hashCode" => V::Int(a(0).hash()), "toString" => V::text(a(0).to_string()), _ => V::Bool(a(0).bool()?) },
        ("Character", _) => {
            let n = cast(a(0).clone(), &Ty::Int, false)?.int()?;
            let c = char::from_u32(n as u32).unwrap_or('\u{fffd}');
            use unicode_general_category::{GeneralCategory as G, get_general_category};
            let digit = |c: char| get_general_category(c) == G::DecimalNumber;
            let letter = |c: char| matches!(get_general_category(c), G::UppercaseLetter | G::LowercaseLetter | G::TitlecaseLetter | G::ModifierLetter | G::OtherLetter);
            match name {
                "compare" => V::Int(n - a(1).int()?), "hashCode" => V::Int(n), "isAlphabetic" => V::Bool(c.is_alphabetic()), "isDigit" => V::Bool(digit(c)), "isLetter" => V::Bool(letter(c)), "isLetterOrDigit" => V::Bool(letter(c) || digit(c)), "isLowerCase" => V::Bool(c.is_lowercase()), "isUpperCase" => V::Bool(c.is_uppercase()),
                "isWhitespace" => V::Bool(matches!(n, 9..=13 | 28..=31) || matches!(get_general_category(c), G::SpaceSeparator | G::LineSeparator | G::ParagraphSeparator) && !matches!(n, 0xA0 | 0x2007 | 0x202F)), "isSpaceChar" => V::Bool(matches!(get_general_category(c), G::SpaceSeparator | G::LineSeparator | G::ParagraphSeparator)),
                "getNumericValue" => V::Int(c.to_digit(36).map_or(-1, |d| d as i32)), "digit" => V::Int(c.to_digit(a(1).int()?.clamp(2, 36) as u32).map_or(-1, |d| d as i32)), "toLowerCase" => V::Char(c.to_lowercase().next().unwrap_or(c) as u16), "toUpperCase" => { let mut up = c.to_uppercase(); V::Char(if up.len() == 1 { up.next().unwrap_or(c) } else { c } as u16) } "toString" => V::text(c.to_string()), _ => V::Char(n as u16),
            }
        }
        ("String", "valueOf" | "copyValueOf") => V::text(if let V::List(l) = a(0) && l.of == Some(Ty::Char) { l.all.borrow().iter().map(V::to_string).collect() } else { a(0).to_string() }),
        ("String", "join") => V::text(joined(&a(1).items()?, &a(0).str()?)?),
        ("String", _) => { let from = args.len() - 2; V::text(format(&a(from).str()?, &a(from + 1).items()?)?) }
        ("System", "currentTimeMillis") => V::Long(now()), ("System", _) => V::Long(now() * 1_000_000),
        ("Objects", _) => match name { "equals" => V::Bool(a(0).equals(a(1))), "hashCode" => V::Int(a(0).hash()), "hash" => V::Int(a(0).hash()), "isNull" => V::Bool(a(0).is_null()), "nonNull" => V::Bool(!a(0).is_null()), "requireNonNull" => if a(0).is_null() { return thrown("NullPointerException", args.get(1).map_or_else(|| "null".into(), V::to_string)) } else { a(0).clone() }, "compare" => if a(0).is(a(1)) { V::Int(0) } else { m.call(a(2), vec![a(0).clone(), a(1).clone()])? }, _ => V::text(if a(0).is_null() && args.len() > 1 { a(1).to_string() } else { a(0).to_string() }) },
        ("Collections", _) => match name {
            "sort" => { sort(m, a(0), args.get(1).filter(|v| !v.is_null()))?; V::Null }
            "reverse" => { writable(a(0))?.all.borrow_mut().reverse(); V::Null }
            "max" | "min" => best(m, a(0).items()?, args.get(1), name == "max")?.ok_or(()).or_else(|()| thrown("NoSuchElementException", "null"))?,
            "frequency" => V::Int(a(0).items()?.iter().filter(|v| a(1).equals(v)).count() as i32),
            "emptyList" => List::fixed(vec![]), "emptyMap" => V::Map(Dict::fixed(Order::Hash, vec![])), "emptySet" => V::Set(Dict::fixed(Order::Hash, vec![])),
            "singletonList" => List::fixed(vec![a(0).clone()]), "singleton" => V::Set(Dict::fixed(Order::Linked, [(a(0).clone(), V::Null)])), "singletonMap" => V::Map(Dict::fixed(Order::Linked, [(a(0).clone(), a(1).clone())])),
            "unmodifiableList" => List::fixed(a(0).items()?), "unmodifiableCollection" => List::fixed(a(0).items()?), "unmodifiableSet" => V::Set(Dict::fixed(Order::Linked, a(0).items()?.into_iter().map(|k| (k, V::Null)))),
            "unmodifiableMap" => match a(0) { V::Map(d) => V::Map(Dict::fixed(Order::Linked, d.pairs())), v => return v.wrong("java.util.Map") },
            "reverseOrder" => return fun(Fun::Turned(args.first().cloned())),
            "addAll" => { let mut any = false; for v in a(1).items()? { any |= method(m, a(0), "add", vec![v])?.bool()? } V::Bool(any) }
            "swap" => { let l = writable(a(0))?; let (i, j) = (place(a(1), l)?, place(a(2), l)?); l.all.borrow_mut().swap(i, j); V::Null }
            "nCopies" => { let n = a(0).int()?; if n < 0 { return argument(format!("List length = {n}")) } limits::room(n as usize * EACH)?; List::fixed(vec![a(1).clone(); n as usize]) }
            "disjoint" => { let b = a(1).items()?; V::Bool(!a(0).items()?.iter().any(|v| among(&b, v))) }
            "fill" => { writable(a(0))?; if let V::List(l) = a(0) { limits::put_in(l, a(1)); let n = l.all.borrow().len(); let _was = l.all.replace(vec![a(1).clone(); n]); } V::Null }
            "rotate" => { let l = writable(a(0))?; let (n, by) = (l.all.borrow().len(), a(1).int()?); if n > 0 { l.all.borrow_mut().rotate_right(by.rem_euclid(n as i32) as usize) } V::Null }
            _ => {
                let (all, mut low, mut high) = (a(0).items()?, 0i32, 0i32);
                high += all.len() as i32 - 1;
                while low <= high { let mid = (low + high) / 2; match against(m, args.get(2), &all[mid as usize], a(1))? { Ordering::Less => low = mid + 1, Ordering::Greater => high = mid - 1, Ordering::Equal => return Ok(V::Int(mid)) } }
                V::Int(-(low + 1))
            }
        },
        ("Arrays", "asList") => List::new(a(0).items()?), ("Arrays", "deepToString") => V::text(deep(a(0))), ("Arrays", "deepEquals") => V::Bool(List::new(a(0).items()?).equals(&List::new(a(1).items()?))), ("Arrays", _) => V::Int(List::new(a(0).items()?).hash()),
        ("Pattern", _) => V::text(format!("\\Q{}\\E", a(0).str()?)), ("Matcher", _) => V::text(a(0).str()?.replace('\\', "\\\\").replace('$', "\\$")),
        ("Map.Entry", "comparingByKey") => return fun(Fun::EntryKey(args.first().cloned())), ("Map.Entry", _) => return fun(Fun::EntryValue(args.first().cloned())),
        ("Comparator", "naturalOrder") => return fun(Fun::Natural), ("Comparator", "reverseOrder") => return fun(Fun::Turned(None)), ("Comparator", _) => return fun(Fun::By(a(0).clone(), args.get(1).cloned())),
        ("Optional", "empty") => V::obj(Obj::Optional(None)), ("Optional", "of") if a(0).is_null() => return thrown("NullPointerException", "null"), ("Optional", _) => V::obj(Obj::Optional(Some(a(0).clone()).filter(|v| !v.is_null()))),
        ("Function", _) => return fun(Fun::Same),
        ("Stream" | "IntStream" | "LongStream" | "DoubleStream", _) => {
            let of = match class { "IntStream" => Of::Int, "LongStream" => Of::Long, "DoubleStream" => Of::Double, _ => Of::Any };
            let all = match name {
                "empty" => vec![],
                "of" => match a(0) { V::List(l) if l.of.is_some() => a(0).items()?, v => vec![v.clone()] },
                "concat" => { let mut all = taken(a(0))?.all; all.extend(taken(a(1))?.all); all }
                _ => {
                    let (from, to) = (a(0).long()?, a(1).long()?.saturating_add(i64::from(name == "rangeClosed")));
                    limits::room(usize::try_from(to.saturating_sub(from)).unwrap_or(0).saturating_mul(EACH))?;
                    (from..to).map(|n| if of == Of::Int { V::Int(n as i32) } else { V::Long(n) }).collect()
                }
            };
            stream(of, all)
        }
        ("Collectors", _) => {
            let down = |i: usize| -> Run<Box<Collector>> { match a(i) { V::Obj(o) if let Obj::Collector(c) = &**o => { if c.deep() > 100 { return thrown("StackOverflowError", "collectors that are too deep in each other") } Ok(Box::new(c.clone())) } v => v.wrong("java.util.stream.Collector") } };
            let f = |i: usize| a(i).clone();
            let of = if name.ends_with("Int") { Of::Int } else if name.ends_with("Long") { Of::Long } else { Of::Double };
            V::obj(Obj::Collector(match name {
                "toList" => Collector::List, "toSet" => Collector::Set, "toCollection" => Collector::Into(f(0)), "counting" => Collector::Count, "maxBy" => Collector::Best(f(0), true), "minBy" => Collector::Best(f(0), false),
                "joining" => { let s = |i: usize| args.get(i).map_or(Ok(String::new()), |v| v.str().map(|s| s.to_string())); Collector::Join(s(0)?, s(1)?, s(2)?) }
                "toMap" => Collector::Map(f(0), f(1), args.get(2).cloned(), args.get(3).cloned()),
                "groupingBy" => match args.len() { 1 => Collector::Group(f(0), None, Box::new(Collector::List)), 2 => Collector::Group(f(0), None, down(1)?), _ => Collector::Group(f(0), Some(f(1)), down(2)?) },
                "partitioningBy" => Collector::Parts(f(0), if args.len() > 1 { down(1)? } else { Box::new(Collector::List) }), "mapping" => Collector::Of(f(0), down(1)?), "collectingAndThen" => Collector::Then(down(0)?, f(1)),
                "reducing" => match args.len() { 1 => Collector::Reduce(None, None, f(0)), 2 => Collector::Reduce(Some(f(0)), None, f(1)), _ => Collector::Reduce(Some(f(0)), Some(f(1)), f(2)) },
                n if n.starts_with("summing") => Collector::Sum(of, f(0)), n if n.starts_with("averaging") => Collector::Average(f(0)), _ => Collector::Stats(of, f(0)),
            }))
        }
        ("BigInteger", _) => V::obj(Obj::Big(i128::from(a(0).long()?))),
        ("Processors", _) => crate::ingest::fields::processor(name, &args)?,
        ("MovingFunctions", _) => { let all = a(0).items()?.iter().map(V::double).collect::<Run<Vec<_>>>()?; V::Double(moving(name, &all, &args[1..])?) }
        _ => return time::fixed(class, name, args),
    })
}
fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) }
fn chance() -> f64 { let mut b = [0u8; 8]; let _ = getrandom::fill(&mut b); (u64::from_le_bytes(b) >> 11) as f64 / (1u64 << 53) as f64 }
fn deep(v: &V) -> String { match v { V::List(l) if l.of.is_some() => format!("[{}]", l.all.borrow().iter().map(deep).collect::<Vec<_>>().join(", ")), v => v.to_string() } }

/// What Elasticsearch has for [moving_fn].
fn moving(name: &str, all: &[f64], rest: &[V]) -> Run<f64> {
    let known: Vec<f64> = all.iter().copied().filter(|v| !v.is_nan()).collect();
    let (nan, n) = (f64::NAN, known.len() as f64);
    let given = |i: usize| rest[i].double();
    Ok(match name {
        "max" => if all.is_empty() || known.len() < all.len() { nan } else { known.iter().copied().fold(f64::NEG_INFINITY, f64::max) },
        "min" => if all.is_empty() || known.len() < all.len() { nan } else { known.iter().copied().fold(f64::INFINITY, f64::min) },
        "sum" => { let mut sum = crate::aggs::Sum::default(); for v in all { sum.add(*v) } sum.value }
        "stdDev" => { let mean = given(0)?; if mean.is_nan() { nan } else { (known.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n).sqrt() } }
        "unweightedAvg" => if known.is_empty() { nan } else { known.iter().sum::<f64>() / n },
        "linearWeightedAvg" => { let (mut sum, mut total, mut now) = (0.0, 0.0, 1.0); for v in &known { sum += v * now; total += now; now += 1.0 } if total == 0.0 { nan } else { sum / total } }
        "ewma" => { let a = given(0)?; known.iter().copied().reduce(|mean, v| v * a + mean * (1.0 - a)).unwrap_or(nan) }
        "holt" => {
            let (a, b) = (given(0)?, given(1)?);
            let (mut level, mut trend, mut first) = (0.0, 0.0, true);
            for v in &known { if first { level = *v; first = false } else { let s = a * v + (1.0 - a) * (level + trend); trend = b * (s - level) + (1.0 - b) * trend; level = s } }
            if first { nan } else { level }
        }
        _ => {
            let (a, b, g, period, times) = (given(0)?, given(1)?, given(2)?, rest[3].int()?.max(0) as usize, rest[4].bool()?);
            if all.len() < period * 2 { return argument(format!("Holt-Winters aggregation requires at least (2 * period == 2 * {period} == {}) data-points to function.  Only [{}] were provided.", 2 * period, all.len())) }
            if known.is_empty() { return Ok(nan) }
            let mut vs: Vec<f64> = known.iter().map(|v| v + if times { 1e-10 } else { 0.0 }).collect();
            vs.resize(all.len(), 0.0);
            let (mut s, mut t) = (0.0, 0.0);
            for i in 0..period { s += vs[i]; t += (vs[i + period] - vs[i]) / period as f64 }
            s /= period as f64;
            t /= period as f64;
            let mut season = vec![0.0; vs.len()];
            if s != 0.0 { for i in 0..period { season[i] = vs[i] / s } }
            let (mut s0, mut t0) = (s, 0.0);
            for i in period..vs.len() {
                s = if times { a * (vs[i] / season[i - period]) } else { a * (vs[i] - season[i - period]) } + (1.0 - a) * (s0 + t0);
                t = b * (s - s0) + (1.0 - b) * t0;
                season[i] = if times { g * (vs[i] / (s0 + t0)) } else { g * (vs[i] - (s0 - t0)) } + (1.0 - g) * season[i - period];
                (s0, t0) = (s, t);
            }
            let last = season[all.len() - period];
            if times { (s + t) * last } else { s + t + last }
        }
    })
}

/// `String.format`, for the usual conversions.
fn format(how: &str, args: &[V]) -> Run<String> {
    let (mut out, mut rest, mut next) = (String::new(), how, 0);
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let end = rest.find(|c: char| c.is_ascii_alphabetic() || c == '%').ok_or(()).or_else(|()| argument("a conversion that doesn't end"))?;
        let (spec, kind) = (&rest[..end], rest[end..].chars().next().unwrap_or('%'));
        rest = &rest[end + 1..];
        let (index, spec) = spec.split_once('$').map_or((None, spec), |(i, s)| (i.parse::<usize>().ok(), s));
        let flags: String = spec.chars().take_while(|c| "-+ 0,(#".contains(*c)).collect();
        let (width, digits) = spec[flags.len()..].split_once('.').map_or((&spec[flags.len()..], None), |(w, d)| (w, d.parse::<usize>().ok()));
        let width = width.parse::<usize>().unwrap_or(0);
        limits::room(width.saturating_add(digits.unwrap_or(0)).saturating_mul(4))?;
        if kind == 'n' { out.push('\n'); continue }
        let has = |c: char| flags.contains(c);
        let mut text = if kind == '%' { "%".into() } else {
            let i = index.map_or_else(|| { next += 1; next - 1 }, |i| i.saturating_sub(1));
            let Some(v) = args.get(i) else { return thrown("IllegalArgumentException", format!("Format specifier '%{spec}{kind}'")) };
            let wrong = || thrown("IllegalArgumentException", format!("{kind} != {}", v.class()));
            let signed = |minus: bool, s: String| { let s = if has(',') { grouped(&s) } else { s }; let sign = if minus { "-" } else if has('+') { "+" } else if has(' ') { " " } else { "" }; let zeros = if has('0') { width.saturating_sub(s.len() + sign.len()) } else { 0 }; if minus && has('(') { format!("({s})") } else { format!("{sign}{}{s}", "0".repeat(zeros)) } };
            match kind {
                's' | 'S' => { let s = v.to_string(); match digits { Some(n) => s.chars().take(n).collect(), None => s } }
                'b' | 'B' => match v { V::Null => "false".into(), V::Bool(b) => b.to_string(), _ => "true".into() },
                'c' => match v { V::Char(_) => v.to_string(), V::Int(n) => char::from_u32(*n as u32).unwrap_or('?').to_string(), V::Null => "null".into(), _ => return wrong() },
                _ if v.is_null() => "null".into(),
                'd' => match v { V::Byte(_) | V::Short(_) | V::Int(_) | V::Long(_) => { let n = v.long()?; signed(n < 0, n.unsigned_abs().to_string()) } V::Obj(o) if let Obj::Big(n) = &**o => signed(*n < 0, n.unsigned_abs().to_string()), _ => return wrong() },
                'x' | 'X' | 'o' => { let base = if kind == 'o' { 8 } else { 16 }; let s = match v { V::Int(n) => bits(u64::from(*n as u32), base), V::Long(n) => bits(*n as u64, base), _ => return wrong() }; if has('0') { format!("{s:0>width$}") } else { s } }
                'f' | 'e' | 'E' => {
                    let n = match v { V::Double(_) | V::Float(_) => if let V::Float(f) = v { crate::numbers::java_single(*f).parse().unwrap_or(f64::from(*f)) } else { v.double()? }, _ => return wrong() };
                    if !n.is_finite() { java_number(n) } else if kind == 'f' { signed(n.is_sign_negative(), rounded(n.abs(), digits.unwrap_or(6))) } else {
                        let e = if n == 0.0 { 0 } else { n.abs().log10().floor() as i32 };
                        let mut s = (rounded(n.abs() / 10f64.powi(e), digits.unwrap_or(6)), e);
                        if s.0.starts_with("10") { s = (rounded(n.abs() / 10f64.powi(e + 1), digits.unwrap_or(6)), e + 1) }
                        signed(n.is_sign_negative(), format!("{}e{}{:02}", s.0, if s.1 < 0 { '-' } else { '+' }, s.1.abs()))
                    }
                }
                _ => return thrown("IllegalArgumentException", format!("Conversion = '{kind}'")),
            }
        };
        if kind.is_ascii_uppercase() { text = text.to_uppercase() }
        let n = text.chars().count();
        let gap = " ".repeat(width.saturating_sub(n));
        out.push_str(&if has('-') { text + &gap } else { gap + &text });
    }
    out.push_str(rest);
    Ok(out)
}
fn grouped(s: &str) -> String { let (whole, rest) = s.split_once('.').map_or((s, None), |(a, b)| (a, Some(b))); let mut out = String::new(); for (i, c) in whole.chars().enumerate() { if i > 0 && (whole.len() - i) % 3 == 0 { out.push(',') } out.push(c) } if let Some(r) = rest { out.push('.'); out.push_str(r) } out }
/// A number with this many digits after the point. Java rounds what it would write, halves going up.
fn rounded(n: f64, digits: usize) -> String {
    let plain = format!("{n}");
    let (whole, rest) = plain.split_once('.').unwrap_or((&plain, ""));
    if rest.len() <= digits { return if digits == 0 { whole.into() } else { format!("{whole}.{rest:0<digits$}") } }
    let mut all: Vec<u8> = whole.bytes().chain(rest.bytes().take(digits)).collect();
    if rest.as_bytes()[digits] >= b'5' { let mut i = all.len(); loop { if i == 0 { all.insert(0, b'1'); break } i -= 1; if all[i] == b'9' { all[i] = b'0' } else { all[i] += 1; break } } }
    let s = String::from_utf8(all).unwrap_or_default();
    if digits == 0 { s } else { format!("{}.{}", &s[..s.len() - digits], &s[s.len() - digits..]) }
}

// ---- functions, and what they're used for ------------------------------------------------------------------------------
pub fn ready(m: &Machine, f: &Fun, args: Vec<V>) -> Run<V> {
    let int = |o: Ordering| Ok(V::Int(match o { Ordering::Less => -1, Ordering::Equal => 0, Ordering::Greater => 1 }));
    let two = || -> Run<(&V, &V)> { match &args[..] { [a, b] => Ok((a, b)), _ => argument("a comparator compares two things") } };
    let part = |v: &V, key: bool| match v { V::Obj(o) if let Obj::Entry(k, v, _) = &**o => Ok(if key { k.clone() } else { v.borrow().clone() }), v => v.wrong("java.util.Map$Entry") };
    match f {
        Fun::Natural => { let (a, b) = two()?; int(compare(a, b)?) }
        Fun::Turned(by) => { let (a, b) = two()?; int(against(m, by.as_ref(), b, a)?) }
        Fun::By(key, by) => { let (a, b) = two()?; int(against(m, by.as_ref(), &m.call(key, vec![a.clone()])?, &m.call(key, vec![b.clone()])?)?) }
        Fun::Then(first, then) => { let (a, b) = two()?; let o = against(m, Some(first), a, b)?; int(if o == Ordering::Equal { against(m, Some(then), a, b)? } else { o }) }
        Fun::EntryKey(by) | Fun::EntryValue(by) => { let ((a, b), key) = (two()?, matches!(f, Fun::EntryKey(_))); int(against(m, by.as_ref(), &part(a, key)?, &part(b, key)?)?) }
        Fun::Same => Ok(args.into_iter().next().unwrap_or(V::Null)),
        Fun::Tests(p) => Ok(V::Bool(p.has(&args[0].str()?))),
        _ => argument("not a function of Java's"),
    }
}
fn against(m: &Machine, by: Option<&V>, a: &V, b: &V) -> Run<Ordering> { match by.filter(|v| !v.is_null()) { None => compare(a, b), Some(f) => Ok(m.call(f, vec![a.clone(), b.clone()])?.int()?.cmp(&0)) } }
fn sorted(m: &Machine, all: &mut [V], by: Option<&V>) -> Run<()> {
    let mut failed = None;
    all.sort_by(|a, b| if failed.is_some() { Ordering::Equal } else { against(m, by, a, b).unwrap_or_else(|t| { failed = Some(t); Ordering::Equal }) });
    failed.map_or(Ok(()), Err)
}
fn writable(v: &V) -> Run<&List> { match v { V::List(l) => l.own().map(|()| &**l), V::Null => nothing("list"), v => v.wrong("java.util.List") } }
fn sort(m: &Machine, v: &V, by: Option<&V>) -> Run<()> { let l = writable(v)?; let mut all = l.all.borrow().clone(); sorted(m, &mut all, by)?; *l.all.borrow_mut() = all; l.change(); Ok(()) }
fn best(m: &Machine, all: Vec<V>, by: Option<&V>, most: bool) -> Run<Option<V>> {
    let mut best: Option<V> = None;
    for v in all { if match &best { None => true, Some(b) => { let o = against(m, by, &v, b)?; if most { o == Ordering::Greater } else { o == Ordering::Less } } } { best = Some(v) } }
    Ok(best)
}
fn stream(of: Of, all: Vec<V>) -> V { V::obj(Obj::Stream(RefCell::new(Some(Stream { of, all })))) }
fn taken(v: &V) -> Run<Stream> { match v { V::Obj(o) if let Obj::Stream(s) = &**o => s.borrow_mut().take().ok_or(()).or_else(|()| thrown("IllegalStateException", "stream has already been operated upon or closed")), v => v.wrong("java.util.stream.Stream") } }
fn number(of: Of, v: V) -> Run<V> { match of { Of::Any => Ok(v), Of::Int => cast(v, &Ty::Int, false), Of::Long => cast(v, &Ty::Long, false), Of::Double => cast(v, &Ty::Double, false) } }
fn added(of: Of, all: &[V]) -> Run<V> {
    Ok(match of { Of::Int => V::Int(all.iter().try_fold(0i32, |n, v| Ok(n.wrapping_add(v.int()?)))?), Of::Long => V::Long(all.iter().try_fold(0i64, |n, v| Ok(n.wrapping_add(v.long()?)))?), _ => { let mut sum = crate::aggs::Sum::default(); for v in all { sum.add(v.double()?) } V::Double(sum.value) } })
}
fn stats(of: Of, all: &[V]) -> Run<Stats> { let ns = all.iter().map(V::double).collect::<Run<Vec<_>>>()?; Ok(Stats { of, n: ns.len() as i64, sum: added(of, all).and_then(|v| if of == Of::Int { all.iter().try_fold(0i64, |n, v| Ok(n + v.long()?)).map(|n| n as f64) } else { v.double() })?, low: ns.iter().copied().fold(f64::INFINITY, f64::min), high: ns.iter().copied().fold(f64::NEG_INFINITY, f64::max) }) }

fn collect(m: &Machine, c: &Collector, all: Vec<V>) -> Run<V> {
    let each = |f: &V, all: Vec<V>| all.into_iter().map(|v| m.call(f, vec![v])).collect::<Run<Vec<_>>>();
    Ok(match c {
        Collector::List => List::new(all), Collector::Set => Dict::set(Order::Hash, all),
        Collector::Into(f) => { let to = m.call(f, vec![])?; for v in all { method(m, &to, "add", vec![v])?; } to }
        Collector::Join(sep, start, end) => V::text(format!("{start}{}{end}", joined(&all, sep)?)),
        Collector::Count => V::Long(all.len() as i64), Collector::Sum(of, f) => added(*of, &each(f, all)?)?,
        Collector::Average(f) => { let n = all.len(); V::Double(if n == 0 { 0.0 } else { added(Of::Double, &each(f, all)?)?.double()? / n as f64 }) }
        Collector::Stats(of, f) => V::obj(Obj::Stats(stats(*of, &each(f, all)?)?)), Collector::Best(by, most) => V::obj(Obj::Optional(best(m, all, Some(by), *most)?)),
        Collector::Map(k, v, join, make) => {
            let to = match make { Some(f) => m.call(f, vec![])?, None => V::Map(Rc::new(Dict::of(Order::Hash))) };
            let V::Map(d) = &to else { return to.wrong("java.util.Map") };
            for x in all {
                let (k, v) = (m.call(k, vec![x.clone()])?, m.call(v, vec![x])?);
                if v.is_null() { return thrown("NullPointerException", "null") }
                let v = match (d.get(&k), join) { (None, _) => v, (Some(old), Some(f)) => m.call(f, vec![old, v])?, (Some(old), None) => return thrown("IllegalStateException", format!("Duplicate key {k} (attempted merging values {old} and {v})")) };
                d.put(k, v);
            }
            to
        }
        Collector::Group(by, make, down) => {
            let mut groups: Vec<(V, Vec<V>)> = vec![];
            let known = Dict::of(Order::Linked);
            for v in all { let k = m.call(by, vec![v.clone()])?; if k.is_null() { return thrown("NullPointerException", "element cannot be mapped to a null key") } let at = match known.get(&k) { Some(V::Int(i)) => i as usize, _ => { known.put(k.clone(), V::Int(groups.len() as i32)); groups.push((k, vec![])); groups.len() - 1 } }; groups[at].1.push(v) }
            let to = match make { Some(f) => m.call(f, vec![])?, None => V::Map(Rc::new(Dict::of(Order::Hash))) };
            let V::Map(d) = &to else { return to.wrong("java.util.Map") };
            for (k, all) in groups { d.put(k, collect(m, down, all)?); }
            to
        }
        Collector::Parts(test, down) => { let (mut yes, mut no) = (vec![], vec![]); for v in all { if m.call(test, vec![v.clone()])?.bool()? { yes.push(v) } else { no.push(v) } } V::Map(Dict::filled(Order::Linked, [(V::Bool(false), collect(m, down, no)?), (V::Bool(true), collect(m, down, yes)?)])) }
        Collector::Of(f, down) => { let all = each(f, all)?; collect(m, down, all)? } Collector::Then(down, f) => { let v = collect(m, down, all)?; m.call(f, vec![v])? }
        Collector::Reduce(first, of, f) => {
            let mut all = match of { Some(g) => each(g, all)?, None => all }.into_iter();
            let Some(mut v) = first.clone().or_else(|| all.next()) else { return Ok(V::obj(Obj::Optional(None))) };
            for x in all { v = m.call(f, vec![v, x])? }
            if first.is_some() { v } else { V::obj(Obj::Optional(Some(v))) }
        }
    })
}
fn on_stream(m: &Machine, s: Stream, on: &V, name: &str, args: &[V]) -> Run<V> {
    let Stream { of, all } = s;
    let f = |v: V| m.call(&args[0], vec![v]);
    let to = |of: Of, all: Vec<V>| -> Run<V> { Ok(stream(of, all.into_iter().map(|v| number(of, f(v)?)).collect::<Run<_>>()?)) };
    let optional = |v: Option<V>| Ok(V::obj(Obj::Optional(v)));
    let empty = |all: &[V]| all.is_empty();
    match (name, args.len()) {
        ("map", 1) => to(of, all), ("mapToObj", 1) => to(Of::Any, all), ("mapToInt", 1) => to(Of::Int, all), ("mapToLong", 1) => to(Of::Long, all), ("mapToDouble", 1) => to(Of::Double, all),
        ("filter", 1) => { let mut out = vec![]; for v in all { if f(v.clone())?.bool()? { out.push(v) } } Ok(stream(of, out)) }
        ("flatMap", 1) => { let mut out = vec![]; for v in all { let s = f(v)?; if !s.is_null() { out.extend(taken(&s)?.all) } } Ok(stream(of, out)) }
        ("distinct", 0) => Ok(stream(of, Dict::filled(Order::Linked, all.into_iter().map(|k| (k, V::Null))).keys())),
        ("sorted", 0 | 1) => { let mut all = all; sorted(m, &mut all, args.first())?; Ok(stream(of, all)) }
        ("limit" | "skip", 1) => { let n = args[0].long()?; if n < 0 { return argument(n.to_string()) } let n = (n as usize).min(all.len()); Ok(stream(of, if name == "limit" { all[..n].to_vec() } else { all[n..].to_vec() })) }
        ("peek", 1) => { for v in &all { f(v.clone())?; } Ok(stream(of, all)) }
        ("forEach" | "forEachOrdered", 1) => { for v in all { f(v)?; } Ok(V::Null) }
        ("sequential" | "unordered", 0) => Ok(stream(of, all)), ("boxed", 0) => Ok(stream(Of::Any, all)), ("asLongStream", 0) => Ok(stream(Of::Long, all.into_iter().map(|v| number(Of::Long, v)).collect::<Run<_>>()?)), ("asDoubleStream", 0) => Ok(stream(Of::Double, all.into_iter().map(|v| number(Of::Double, v)).collect::<Run<_>>()?)),
        ("anyMatch" | "allMatch" | "noneMatch", 1) => { for v in all { if f(v)?.bool()? != (name == "allMatch") { return Ok(V::Bool(name == "anyMatch")) } } Ok(V::Bool(name != "anyMatch")) }
        ("count", 0) => Ok(V::Long(all.len() as i64)), ("findFirst" | "findAny", 0) => match all.into_iter().next() { Some(V::Null) => thrown("NullPointerException", "null"), v => optional(v) },
        ("max" | "min", 0 | 1) => optional(best(m, all, args.first(), name == "max")?),
        ("sum", 0) if of != Of::Any => added(of, &all), ("average", 0) if of != Of::Any => optional(if empty(&all) { None } else { Some(V::Double(added(if of == Of::Int { Of::Long } else { of }, &all)?.double()? / all.len() as f64)) }),
        ("summaryStatistics", 0) if of != Of::Any => Ok(V::obj(Obj::Stats(stats(of, &all)?))),
        ("reduce", 1) => { let mut all = all.into_iter(); let Some(mut v) = all.next() else { return optional(None) }; for x in all { v = m.call(&args[0], vec![v, x])? } optional(Some(v)) }
        ("reduce", 2 | 3) => { let mut v = args[0].clone(); for x in all { v = m.call(&args[1], vec![v, x])? } Ok(v) }
        ("collect", 1) => match &args[0] { V::Obj(o) if let Obj::Collector(c) = &**o => collect(m, c, all), v => v.wrong("java.util.stream.Collector") },
        ("collect", 3) => { let to = m.call(&args[0], vec![])?; for v in all { m.call(&args[1], vec![to.clone(), v])?; } Ok(to) }
        ("toArray", 0 | 1) => Ok(List::array(match of { Of::Any => Ty::Def, Of::Int => Ty::Int, Of::Long => Ty::Long, Of::Double => Ty::Double }, all)), ("iterator", 0) => Ok(V::obj(Obj::Iter(RefCell::new(Going::over(&List::fixed(all))?)))),
        _ => missing(on, name, args.len()),
    }
}

// ---- methods ------------------------------------------------------------------------------------------------------------
/// A place in a text, counted in Java's characters, as one in bytes.
fn byte(s: &str, n: usize) -> usize { if s.is_ascii() { return n } let mut left = n; for (i, c) in s.char_indices() { if left == 0 { return i } left = left.saturating_sub(c.len_utf16()) } s.len() }
fn units(s: &str) -> usize { if s.is_ascii() { s.len() } else { s.encode_utf16().count() } }
fn unit(s: &str, i: i32) -> Run<u16> {
    let v = if i < 0 { None } else if s.is_ascii() { s.as_bytes().get(i as usize).map(|b| u16::from(*b)) } else { s.encode_utf16().nth(i as usize) };
    v.ok_or(()).or_else(|()| thrown("StringIndexOutOfBoundsException", format!("Index {i} out of bounds for length {}", units(s))))
}
fn part<'s>(s: &'s str, from: i32, to: i32) -> Run<&'s str> {
    let n = units(s) as i32;
    if from < 0 || to > n || from > to { return thrown("StringIndexOutOfBoundsException", format!("begin {from}, end {to}, length {n}")) }
    Ok(&s[byte(s, from as usize)..byte(s, to as usize)])
}
fn found(s: &str, at: Option<usize>) -> V { V::Int(at.map_or(-1, |i| units(&s[..i]) as i32)) }

/// Call a method of something.
pub fn method(m: &Machine, on: &V, name: &str, args: Vec<V>) -> Run<V> {
    limits::steps(match on { V::Str(s) => s.len() / 4096, V::List(l) => l.all.borrow().len() / 64, V::Map(d) | V::Set(d) => d.all.borrow().len() / 64, _ => 0 })?;
    match on {
        V::Null => return nothing(name),
        V::Obj(o) if let Obj::Thing(t) = &**o => {
            if let Some(v) = t.call(name, &args) { return v }
            if let Some(all) = t.items() { return method(m, &List::fixed(all?), name, args) }
        }
        V::Str(s) => if let Some(v) = on_text(m, s, name, &args)? { return Ok(v) },
        V::List(l) => if l.of.is_none() && let Some(v) = on_list(m, on, l, name, &args)? { return Ok(v) },
        V::Set(d) => if let Some(v) = on_set(m, on, d, name, &args)? { return Ok(v) },
        V::Map(d) => if let Some(v) = on_map(m, on, d, name, &args)? { return Ok(v) },
        V::Obj(o) => if let Some(v) = on_object(m, on, o, name, &args)? { return Ok(v) },
        V::Bool(b) => match (name, &args[..]) { ("booleanValue", []) => return Ok(V::Bool(*b)), ("compareTo", [_]) => return order(compare(on, &args[0])?), _ => {} },
        V::Char(c) => match (name, &args[..]) { ("charValue", []) => return Ok(V::Char(*c)), ("compareTo", [V::Char(d)]) => return Ok(V::Int(i32::from(*c) - i32::from(*d))), _ => {} },
        _ => match (name, &args[..]) {
            ("intValue", []) => return Ok(V::Int(on.int()?)), ("longValue", []) => return Ok(V::Long(on.long()?)), ("doubleValue", []) => return Ok(V::Double(on.double()?)), ("floatValue", []) => return cast(on.clone(), &Ty::Float, true), ("shortValue", []) => return Ok(V::Short(on.int()? as i16)), ("byteValue", []) => return Ok(V::Byte(on.int()? as i8)),
            ("compareTo", [_]) => return order(compare(on, &args[0])?), ("isNaN", []) if matches!(on, V::Double(_) | V::Float(_)) => return Ok(V::Bool(on.double()?.is_nan())), ("isInfinite", []) if matches!(on, V::Double(_) | V::Float(_)) => return Ok(V::Bool(on.double()?.is_infinite())), _ => {}
        },
    }
    match (name, &args[..]) { ("toString", []) => Ok(V::text(on.to_string())), ("equals", [v]) => Ok(V::Bool(on.equals(v))), ("hashCode", []) => Ok(V::Int(on.hash())), _ => missing(on, name, args.len()) }
}
fn order(o: Ordering) -> Run<V> { Ok(V::Int(match o { Ordering::Less => -1, Ordering::Equal => 0, Ordering::Greater => 1 })) }

fn on_text(m: &Machine, s: &Arc<str>, name: &str, args: &[V]) -> Run<Option<V>> {
    let t = |i: usize| args[i].str();
    let int = |i: usize| cast(args[i].clone(), &Ty::Int, false)?.int();
    Ok(Some(match (name, args.len()) {
        ("length", 0) => V::Int(units(s) as i32), ("isEmpty", 0) => V::Bool(s.is_empty()), ("charAt", 1) => V::Char(unit(s, int(0)?)?), ("trim", 0) => V::text(s.trim_matches(|c: char| c <= ' ')),
        ("contains", 1) => V::Bool(s.contains(&*t(0)?)), ("startsWith", 1) => V::Bool(s.starts_with(&*t(0)?)), ("endsWith", 1) => V::Bool(s.ends_with(&*t(0)?)), ("startsWith", 2) => { let from = int(1)?; V::Bool(from >= 0 && from as usize <= units(s) && s[byte(s, from as usize)..].starts_with(&*t(0)?)) }
        ("toLowerCase", 0 | 1) => V::text(s.to_lowercase()), ("toUpperCase", 0 | 1) => V::text(s.to_uppercase()), ("concat", 1) => { let more = t(0)?; limits::room((s.len() + more.len()) * 2)?; V::text(format!("{s}{more}")) }, ("equalsIgnoreCase", 1) => V::Bool(matches!(&args[0], V::Str(o) if s.to_lowercase() == o.to_lowercase())), ("contentEquals", 1) => V::Bool(**s == *t(0)?),
        ("indexOf", 1) => found(s, s.find(&*t(0)?)), ("indexOf", 2) => { let from = byte(s, (int(1)?.max(0) as usize).min(units(s))); found(s, s[from..].find(&*t(0)?).map(|i| i + from)) }
        ("lastIndexOf", 1) => found(s, s.rfind(&*t(0)?)), ("lastIndexOf", 2) => { let (what, from) = (t(0)?, int(1)?); if from < 0 { V::Int(-1) } else { let end = byte(s, (from as usize + units(&what)).min(units(s))); found(s, s[..end].rfind(&*what)) } }
        ("substring", 1) => { let (from, n) = (int(0)?, units(s) as i32); if from < 0 || from > n { return thrown("StringIndexOutOfBoundsException", format!("Range [{from}, {n}) out of bounds for length {n}")) } V::text(part(s, from, n)?) }
        ("substring" | "subSequence", 2) => { let (from, to, n) = (int(0)?, int(1)?, units(s) as i32); if from < 0 || to > n || from > to { return thrown("StringIndexOutOfBoundsException", format!("Range [{from}, {to}) out of bounds for length {n}")) } V::text(part(s, from, to)?) }
        ("replace", 2) => { let (from, to) = (t(0)?, t(1)?); limits::room(s.len().saturating_add(s.matches(&*from).count().saturating_mul(to.len())))?; V::text(s.replace(&*from, &to)) }
        ("compareTo", 1) => { let o = t(0)?; V::Int(s.encode_utf16().zip(o.encode_utf16()).find(|(a, b)| a != b).map_or(units(s) as i32 - units(&o) as i32, |(a, b)| i32::from(a) - i32::from(b))) }
        ("compareToIgnoreCase", 1) => { let (a, b) = (s.to_uppercase().to_lowercase(), t(0)?.to_uppercase().to_lowercase()); V::Int(a.encode_utf16().zip(b.encode_utf16()).find(|(a, b)| a != b).map_or(units(&a) as i32 - units(&b) as i32, |(a, b)| i32::from(a) - i32::from(b))) }
        ("splitOnToken", 1 | 2) => {
            let (by, most) = (t(0)?, if args.len() > 1 { int(1)? } else { -1 });
            if by.is_empty() { return argument("the token to split on can't be empty") }
            limits::room(s.matches(&*by).count() * EACH * 2)?;
            let mut all: Vec<V> = if most > 0 { s.splitn(most as usize, &*by).map(V::text).collect() } else { s.split(&*by).map(V::text).collect() };
            if all.is_empty() { all.push(V::text("")) }
            List::array(Ty::Class("String"), all)
        }
        ("toCharArray" | "chars" | "codePoints", 0) if limits::room(s.len() * EACH).is_err() => return thrown("OutOfMemoryError", "a text that's too long to take apart"),
        ("toCharArray", 0) => List::array(Ty::Char, s.encode_utf16().map(V::Char).collect()), ("chars", 0) => stream(Of::Int, s.encode_utf16().map(|c| V::Int(i32::from(c))).collect()), ("codePoints", 0) => stream(Of::Int, s.chars().map(|c| V::Int(c as i32)).collect()),
        ("codePointAt", 1) => { let i = int(0)?; unit(s, i)?; V::Int(s[byte(s, i as usize)..].chars().next().map_or(0, |c| c as i32)) } ("codePointCount", 2) => V::Int(part(s, int(0)?, int(1)?)?.chars().count() as i32),
        ("sha1", 0) => V::text(hex(&sha1::Sha1::digest(s.as_bytes()))), ("sha256", 0) => V::text(hex(&sha2::Sha256::digest(s.as_bytes()))),
        ("encodeBase64", 0) => V::text(BASE64_STANDARD.encode(s.as_bytes())), ("decodeBase64", 0) => V::text(String::from_utf8_lossy(&BASE64_STANDARD.decode(s.as_bytes()).or_else(|e| argument(format!("Illegal base64: {e}")))?)),
        ("regionMatches", 4) => { let (at, o, from, n) = (int(0)?, t(1)?, int(2)?, int(3)?); V::Bool(at >= 0 && from >= 0 && at + n <= units(s) as i32 && from + n <= units(&o) as i32 && part(s, at, at + n.max(0))? == part(&o, from, from + n.max(0))?) }
        ("replaceAll" | "replaceFirst", 2) => {
            let V::Obj(p) = &args[0] else { return args[0].wrong("java.util.regex.Pattern") };
            let Obj::Pattern(p, text) = &**p else { return args[0].wrong("java.util.regex.Pattern") };
            let (mut out, mut end, mut from) = (String::new(), 0, 0);
            while let Some(g) = p.groups_from(s, from) {
                let (a, b) = g[0].unwrap_or_default();
                out.push_str(&s[end..a]);
                out.push_str(&m.call(&args[1], vec![V::obj(Obj::Matcher(RefCell::new(Matching { p: p.clone(), name: text.clone(), text: s.clone(), at: b, now: Some(g) })))])?.to_string());
                end = b;
                from = if a == b { b + s[b..].chars().next().map_or(1, char::len_utf8) } else { b };
                if name == "replaceFirst" { break }
            }
            out.push_str(&s[end.min(s.len())..]);
            V::text(out)
        }
        _ => return Ok(None),
    }))
}

fn hex(b: &[u8]) -> String { b.iter().map(|b| format!("{b:02x}")).collect() }
/// What every collection has: those of the language Groovy among them.
fn on_many(m: &Machine, on: &V, name: &str, args: &[V]) -> Run<Option<V>> {
    let f = |v: V| m.call(&args[0], vec![v]);
    let all = || on.items();
    Ok(Some(match (name, args.len()) {
        ("size", 0) => V::Int(all()?.len() as i32), ("isEmpty", 0) => V::Bool(all()?.is_empty()), ("contains", 1) => V::Bool(all()?.iter().any(|v| args[0].equals(v))), ("containsAll", 1) => { let all = all()?; V::Bool(args[0].items()?.iter().all(|v| among(&all, v))) }
        ("stream", 0) => stream(Of::Any, all()?), ("iterator" | "listIterator", 0) => V::obj(Obj::Iter(RefCell::new(Going::over(on)?))), ("toArray", 0 | 1) => List::array(Ty::Def, all()?),
        ("forEach", 1) if matches!(on, V::List(_)) => { all_of(on, f)?; V::Null }
        ("forEach" | "each", 1) => { let mut all = Going::over(on)?; while all.more() { f(all.next()?)?; } if name == "each" { on.clone() } else { V::Null } }
        ("eachWithIndex", 1) => { for (i, v) in all()?.into_iter().enumerate() { m.call(&args[0], vec![v, V::Int(i as i32)])?; } on.clone() }
        ("any" | "every", 1) => { for v in all()? { if f(v)?.bool()? == (name == "any") { return Ok(Some(V::Bool(name == "any"))) } } V::Bool(name == "every") }
        ("count", 1) => { let mut n = 0; for v in all()? { n += i32::from(f(v)?.bool()?) } V::Int(n) }
        ("collect", 1) => List::new(all()?.into_iter().map(f).collect::<Run<_>>()?), ("collect", 2) => { for v in all()? { method(m, &args[0], "add", vec![m.call(&args[1], vec![v])?])?; } args[0].clone() }
        ("find", 1) => { for v in all()? { if f(v.clone())?.bool()? { return Ok(Some(v)) } } V::Null }
        ("findAll", 1) => { let mut out = vec![]; for v in all()? { if f(v.clone())?.bool()? { out.push(v) } } List::new(out) }
        ("findResult", 1 | 2) => { let by = args.last().expect("one or two"); for v in all()? { let r = m.call(by, vec![v])?; if !r.is_null() { return Ok(Some(r)) } } if args.len() == 2 { args[0].clone() } else { V::Null } }
        ("findResults", 1) => { let mut out = vec![]; for v in all()? { let r = f(v)?; if !r.is_null() { out.push(r) } } List::new(out) }
        ("split", 1) => { let (mut yes, mut no) = (vec![], vec![]); for v in all()? { if f(v.clone())?.bool()? { yes.push(v) } else { no.push(v) } } List::new(vec![List::new(yes), List::new(no)]) }
        ("groupBy", 1) => { let d = Dict::of(Order::Linked); for v in all()? { let k = f(v.clone())?; match d.get(&k) { Some(V::List(l)) => l.all.borrow_mut().push(v), _ => { d.put(k, List::new(vec![v])); } } } V::Map(Rc::new(d)) }
        ("join", 1) => V::text(joined(&all()?, &args[0].str()?)?),
        ("sum", 0 | 1) => { let mut sum = 0.0; for v in all()? { sum += if args.is_empty() { v } else { f(v)? }.double()? } V::Double(sum) }
        ("asList", 0) if matches!(on, V::List(_)) => on.clone(), ("asList", 0) => List::new(all()?), ("asCollection", 0) => on.clone(),
        _ => return Ok(None),
    }))
}
fn by_path(on: &V, path: &str, none: Option<&V>) -> Run<V> {
    let (mut at, mut list) = (on.clone(), matches!(on, V::List(_)));
    for part in path.split('.') {
        let next = match &at {
            V::Map(d) if !list => d.named(part),
            V::List(l) => match part.parse::<usize>() { Ok(i) => l.all.borrow().get(i).cloned(), Err(_) => return argument(format!("Could not parse [{part}] as a int index into list at path [{path}] and index [0]")) },
            v => return argument(format!("Non-container [{}] at [{part}], index [0] in path [{path}]", v.class())),
        };
        let Some(v) = next else { return none.cloned().ok_or(()).or_else(|()| argument(format!("Could not find value at path [{path}]"))) };
        list = matches!(v, V::List(_));
        at = v;
    }
    Ok(at)
}
fn on_list(m: &Machine, on: &V, l: &Rc<List>, name: &str, args: &[V]) -> Run<Option<V>> {
    const CHANGES: [&str; 13] = ["add", "addAll", "remove", "clear", "removeIf", "removeAll", "retainAll", "sort", "set", "replaceAll", "push", "pop", "addFirst"];
    l.whole()?;
    if CHANGES.contains(&name) {
        // (Of all these, this is the one that's used on the values of a map.)
        if let (Some((V::Map(d), _)), "removeIf", [f]) = (&l.part, name, args) { let n = d.len(); for (k, v) in d.pairs() { if m.call(f, vec![v])?.bool()? { d.take(&k)?; } } return Ok(Some(V::Bool(d.len() < n))) }
        l.own()?;
        let was = l.all.borrow().len();
        let done = change_list(m, on, l, name, args)?;
        if !["set", "removeIf", "removeAll", "retainAll"].contains(&name) || l.all.borrow().len() != was { l.change() }
        return if done.is_some() { Ok(done) } else { on_many(m, on, name, args) }
    }
    let n = l.all.borrow().len();
    let at = |i: usize, end: usize| -> Run<usize> { let v = cast(args[i].clone(), &Ty::Int, false)?.int()?; if v < 0 || v as usize >= end { outside(v.into(), n) } else { Ok(v as usize) } };
    Ok(Some(match (name, args.len()) {
        ("get", 1) => l.all.borrow()[at(0, n)?].clone(), ("size" | "getLength", 0) => V::Int(n as i32),
        ("indexOf", 1) => V::Int(l.all.borrow().iter().position(|v| args[0].equals(v)).map_or(-1, |i| i as i32)), ("lastIndexOf", 1) => V::Int(l.all.borrow().iter().rposition(|v| args[0].equals(v)).map_or(-1, |i| i as i32)),
        ("subList", 2) => { let (from, to) = (args[0].int()?, args[1].int()?); if from < 0 { return thrown("IndexOutOfBoundsException", format!("fromIndex = {from}")) } if to as usize > n { return thrown("IndexOutOfBoundsException", format!("toIndex = {to}")) } if from > to { return argument(format!("fromIndex({from}) > toIndex({to})")) } let part = l.all.borrow()[from as usize..to as usize].to_vec(); List::part(part, on) }
        ("getByPath", 1 | 2) => by_path(on, &args[0].str()?, args.get(1))?, ("clone", 0) => List::new(on.items()?),
        _ => return on_many(m, on, name, args),
    }))
}
fn put_all(l: &Rc<List>, more: &[V]) -> Run<()> { limits::room(more.len() * EACH)?; for v in more { limits::put_in(l, v) } Ok(()) }
fn change_list(m: &Machine, on: &V, l: &Rc<List>, name: &str, args: &[V]) -> Run<Option<V>> {
    let n = l.all.borrow().len();
    let at = |i: usize, end: usize| -> Run<usize> { let v = cast(args[i].clone(), &Ty::Int, false)?.int()?; if v < 0 || v as usize >= end { outside(v.into(), n) } else { Ok(v as usize) } };
    Ok(Some(match (name, args.len()) {
        ("add", 1) => { limits::put_in(l, &args[0]); l.all.borrow_mut().push(args[0].clone()); V::Bool(true) } ("add", 2) => { let i = args[0].int()?; if i < 0 || i as usize > n { return thrown("IndexOutOfBoundsException", format!("Index: {i}, Size: {n}")) } limits::put_in(l, &args[1]); l.all.borrow_mut().insert(i as usize, args[1].clone()); V::Null }
        ("addAll", 1) => { let more = args[0].items()?; let any = !more.is_empty(); put_all(l, &more)?; l.all.borrow_mut().extend(more); V::Bool(any) } ("addAll", 2) => { let (i, more) = (at(0, n + 1)?, args[1].items()?); let any = !more.is_empty(); put_all(l, &more)?; l.all.borrow_mut().splice(i..i, more); V::Bool(any) }
        ("set", 2) => { let i = at(0, n)?; limits::put_in(l, &args[1]); std::mem::replace(&mut l.all.borrow_mut()[i], args[1].clone()) }
        ("remove", 1) => { let i = at(0, n)?; l.all.borrow_mut().remove(i) } ("clear", 0) => { l.all.borrow_mut().clear(); V::Null }
        ("removeIf", 1) => { let mut left = vec![]; for v in on.items()? { if !m.call(&args[0], vec![v.clone()])?.bool()? { left.push(v) } } let any = left.len() < n; let _was = l.all.replace(left); V::Bool(any) }
        ("removeAll" | "retainAll", 1) => { let those = args[0].items()?; let left = on.items()?.into_iter().filter(|v| among(&those, v) == (name == "retainAll")).collect(); let _was = l.all.replace(left); V::Bool(l.all.borrow().len() < n) }
        ("sort", 1) => { sort(m, on, Some(&args[0]).filter(|v| !v.is_null()))?; V::Null } ("replaceAll", 1) => { let all = on.items()?.into_iter().map(|v| m.call(&args[0], vec![v])).collect::<Run<Vec<V>>>()?; put_all(l, &all)?; let _was = l.all.replace(all); V::Null }
        _ => return Ok(None),
    }))
}
fn on_set(m: &Machine, on: &V, d: &Rc<Dict>, name: &str, args: &[V]) -> Run<Option<V>> {
    if d.fixed && ["add", "addAll", "remove", "clear", "removeIf", "removeAll", "retainAll"].contains(&name) || d.view.is_some() && ["add", "addAll"].contains(&name) { return thrown("UnsupportedOperationException", "null") }
    let n = d.len();
    Ok(Some(match (name, args.len()) {
        ("add", 1) => { if d.order == Order::Sorted && let Some(k) = d.keys().first() { compare(&args[0], k)?; } let new = !d.has(&args[0]); if new { limits::put_in_map(d, &args[0]); d.put(args[0].clone(), V::Null); } V::Bool(new) }
        ("addAll", 1) => { for v in args[0].items()? { limits::step()?; if !d.has(&v) { limits::put_in_map(d, &v); d.put(v, V::Null); } } V::Bool(d.len() > n) }
        ("remove", 1) => V::Bool(d.take(&args[0])?.is_some()), ("contains", 1) => V::Bool(d.has(&args[0])), ("size", 0) => V::Int(n as i32), ("clear", 0) => { d.clear()?; V::Null }
        ("removeIf", 1) => { for v in d.keys() { if m.call(&args[0], vec![v.clone()])?.bool()? { d.take(&v)?; } } V::Bool(d.len() < n) }
        ("removeAll" | "retainAll", 1) => { let those = args[0].items()?; for v in d.keys() { if among(&those, &v) != (name == "retainAll") { d.take(&v)?; } } V::Bool(d.len() < n) }
        ("first" | "last", 0) if d.order == Order::Sorted => { let k = d.keys(); if name == "first" { k.first() } else { k.last() }.cloned().ok_or(()).or_else(|()| thrown("NoSuchElementException", "null"))? }
        ("clone", 0) => V::Set(Dict::filled(d.order, d.pairs())),
        _ => return on_many(m, on, name, args),
    }))
}
/// An entry's key and value.
fn halves(e: &V) -> (V, V) { match e { V::Obj(o) if let Obj::Entry(k, v, _) = &**o => (k.clone(), v.borrow().clone()), v => (v.clone(), V::Null) } }
fn entry(d: &Rc<Dict>, k: V, v: V) -> V { V::obj(Obj::Entry(k, RefCell::new(v), Some(d.clone()))) }
fn on_map(m: &Machine, on: &V, d: &Rc<Dict>, name: &str, args: &[V]) -> Run<Option<V>> {
    const CHANGES: [&str; 11] = ["put", "putAll", "putIfAbsent", "remove", "clear", "replace", "replaceAll", "merge", "compute", "computeIfAbsent", "computeIfPresent"];
    if d.fixed && CHANGES.contains(&name) { return thrown("UnsupportedOperationException", "null") }
    let get = |k: &V| d.get(k).unwrap_or(V::Null);
    let put = |k: &V, v: V| if v.is_null() { d.take(k) } else { d.write(k.clone(), v) };
    let two = |f: &V, (k, v): (V, V)| m.call(f, vec![k, v]);
    Ok(Some(match (name, args.len()) {
        ("get", 1) => get(&args[0]), ("containsKey", 1) => V::Bool(d.has(&args[0])), ("containsValue", 1) => V::Bool(d.pairs().iter().any(|p| args[0].equals(&p.1))), ("getOrDefault", 2) => d.get(&args[0]).unwrap_or_else(|| args[1].clone()), ("size", 0) => V::Int(d.len() as i32), ("isEmpty", 0) => V::Bool(d.len() == 0),
        ("put", 2) => { if d.order == Order::Sorted && let Some(k) = d.keys().first() { compare(&args[0], k)?; } d.write(args[0].clone(), args[1].clone())?.unwrap_or(V::Null) }
        ("putAll", 1) => { let V::Map(o) = &args[0] else { return args[0].wrong("java.util.Map") }; for (k, v) in o.pairs() { d.write(k, v)?; } V::Null }
        ("putIfAbsent", 2) => { let old = get(&args[0]); if old.is_null() { d.write(args[0].clone(), args[1].clone())?; } old }
        ("remove", 1) => d.take(&args[0])?.unwrap_or(V::Null), ("remove", 2) => { let same = d.get(&args[0]).is_some_and(|v| v.equals(&args[1])); if same { d.take(&args[0])?; } V::Bool(same) } ("clear", 0) => { d.clear()?; V::Null }
        ("replace", 2) => if d.has(&args[0]) { d.write(args[0].clone(), args[1].clone())?.unwrap_or(V::Null) } else { V::Null }, ("replace", 3) => { let same = d.get(&args[0]).is_some_and(|v| v.equals(&args[1])); if same { d.write(args[0].clone(), args[2].clone())?; } V::Bool(same) }
        ("keySet", 0) => d.view(false), ("entrySet", 0) => d.view(true), ("values", 0) => List::part(d.pairs().into_iter().map(|p| p.1).collect(), on),
        ("forEach", 1) => { all_of(&d.view(true), |e| two(&args[0], halves(&e)))?; V::Null }
        ("each", 1) => { let mut all = Going::over(&d.view(true))?; while all.more() { two(&args[0], halves(&all.next()?))?; } on.clone() }
        ("merge", 3) => { let old = get(&args[0]); if args[1].is_null() { return thrown("NullPointerException", "null") } let v = if old.is_null() { args[1].clone() } else { m.call(&args[2], vec![old, args[1].clone()])? }; put(&args[0], v.clone())?; v }
        ("compute", 2) => { let v = m.call(&args[1], vec![args[0].clone(), get(&args[0])])?; put(&args[0], v.clone())?; v }
        ("computeIfAbsent", 2) => { let old = get(&args[0]); if !old.is_null() { return Ok(Some(old)) } let v = m.call(&args[1], vec![args[0].clone()])?; if !v.is_null() { put(&args[0], v.clone())?; } v }
        ("computeIfPresent", 2) => { let old = get(&args[0]); if old.is_null() { return Ok(Some(V::Null)) } let v = m.call(&args[1], vec![args[0].clone(), old])?; put(&args[0], v.clone())?; v }
        ("replaceAll", 1) => { for (k, v) in d.pairs() { let v = two(&args[0], (k.clone(), v))?; d.write(k, v)?; } V::Null }
        ("any" | "every", 1) => { for p in d.pairs() { if two(&args[0], p)?.bool()? == (name == "any") { return Ok(Some(V::Bool(name == "any"))) } } V::Bool(name == "every") }
        ("count", 1) => { let mut n = 0; for p in d.pairs() { n += i32::from(two(&args[0], p)?.bool()?) } V::Int(n) }
        ("find", 1) => { for (k, v) in d.pairs() { if two(&args[0], (k.clone(), v.clone()))?.bool()? { return Ok(Some(entry(d, k, v))) } } V::Null }
        ("findAll", 1) => { let out = Dict::of(if d.order == Order::Sorted { Order::Sorted } else { Order::Hash }); for (k, v) in d.pairs() { if two(&args[0], (k.clone(), v.clone()))?.bool()? { out.put(k, v); } } V::Map(Rc::new(out)) }
        ("findResult", 1 | 2) => { let by = args.last().expect("one or two"); for p in d.pairs() { let r = two(by, p)?; if !r.is_null() { return Ok(Some(r)) } } if args.len() == 2 { args[0].clone() } else { V::Null } }
        ("findResults", 1) => { let mut out = vec![]; for p in d.pairs() { let r = two(&args[0], p)?; if !r.is_null() { out.push(r) } } List::new(out) }
        ("collect", 1) => List::new(d.pairs().into_iter().map(|p| two(&args[0], p)).collect::<Run<_>>()?), ("collect", 2) => { for p in d.pairs() { method(m, &args[0], "add", vec![two(&args[1], p)?])?; } args[0].clone() }
        ("groupBy", 1) => { let out = Dict::of(Order::Linked); for (k, v) in d.pairs() { let g = two(&args[0], (k.clone(), v.clone()))?; if !out.has(&g) { out.put(g.clone(), V::Map(Rc::new(Dict::of(if d.order == Order::Sorted { Order::Sorted } else { Order::Hash })))); } if let Some(V::Map(to)) = out.get(&g) { to.put(k, v); } } V::Map(Rc::new(out)) }
        ("getByPath", 1 | 2) => by_path(on, &args[0].str()?, args.get(1))?, ("clone", 0) => V::Map(Dict::filled(d.order, d.pairs())),
        ("firstKey" | "lastKey", 0) if d.order == Order::Sorted => { let k = d.keys(); if name == "firstKey" { k.first() } else { k.last() }.cloned().ok_or(()).or_else(|()| thrown("NoSuchElementException", "null"))? }
        _ => return Ok(None),
    }))
}

fn on_object(m: &Machine, on: &V, o: &Rc<Obj>, name: &str, args: &[V]) -> Run<Option<V>> {
    let int = |i: usize| args[i].int();
    let fun = |f: Fun| V::obj(Obj::Fun(f));
    Ok(Some(match &**o {
        Obj::Builder(b) => {
            let len = units(&b.borrow()) as i32;
            match (name, args.len()) {
                ("append", 1) => { b.borrow_mut().push_str(&args[0].to_string()); on.clone() } ("length", 0) => V::Int(len), ("reverse", 0) => { let s = b.borrow().chars().rev().collect(); b.replace(s); on.clone() }
                ("insert", 2) => { let at = int(0)?; if at < 0 || at > len { return thrown("StringIndexOutOfBoundsException", format!("offset {at}, length {len}")) } let i = byte(&b.borrow(), at as usize); b.borrow_mut().insert_str(i, &args[1].to_string()); on.clone() }
                ("setLength", 1) => { let n = int(0)?.max(0) as usize; let i = byte(&b.borrow(), n); if n as i32 <= len { b.borrow_mut().truncate(i) } else { limits::room(n)?; b.borrow_mut().push_str(&"\0".repeat(n - len as usize)) } V::Null }
                ("deleteCharAt", 1) => { let at = int(0)?; if at < 0 || at >= len { return thrown("StringIndexOutOfBoundsException", format!("index {at},length {len}")) } let i = byte(&b.borrow(), at as usize); b.borrow_mut().remove(i); on.clone() }
                ("delete", 2) | ("replace", 3) => { let (from, to) = (int(0)?, int(1)?.min(len)); if from < 0 || from > len || from > to { return thrown("StringIndexOutOfBoundsException", format!("start {from}, end {to}, length {len}")) } let (i, j) = (byte(&b.borrow(), from as usize), byte(&b.borrow(), to as usize)); let with = args.get(2).map_or_else(String::new, V::to_string); b.borrow_mut().replace_range(i..j, &with); on.clone() }
                ("setCharAt", 2) => { let at = int(0)?; unit(&b.borrow(), at)?; let i = byte(&b.borrow(), at as usize); let n = b.borrow()[i..].chars().next().map_or(0, char::len_utf8); b.borrow_mut().replace_range(i..i + n, &args[1].to_string()); V::Null }
                ("charAt" | "indexOf" | "lastIndexOf" | "substring" | "subSequence" | "codePointAt" | "chars" | "codePoints" | "isEmpty" | "replaceAll" | "replaceFirst", _) => { let s: Arc<str> = b.borrow().as_str().into(); return on_text(m, &s, name, args) }
                _ => return Ok(None),
            }
        }
        Obj::Term(s) => return if ["charAt", "chars", "codePoints", "length", "replaceAll", "replaceFirst", "subSequence"].contains(&name) { on_text(m, s, name, args) } else { Ok(None) },
        Obj::Pattern(p, text) => match (name, args.len()) {
            ("matcher", 1) => V::obj(Obj::Matcher(RefCell::new(Matching { p: p.clone(), name: text.clone(), text: args[0].str()?, at: 0, now: None }))), ("pattern", 0) => V::text(text), ("asPredicate", 0) => fun(Fun::Tests(p.clone())),
            ("split" | "splitAsStream", 1 | 2) => {
                let (s, most) = (args[0].str()?, if args.len() > 1 { int(1)? } else { 0 });
                let (mut all, mut end, mut from): (Vec<V>, _, _) = (vec![], 0, 0);
                while let Some(g) = p.groups_from(&s, from) { limits::step()?; let (a, b) = g[0].unwrap_or_default(); if most > 0 && all.len() as i32 == most - 1 { break } from = if a == b { b + s[b..].chars().next().map_or(1, char::len_utf8) } else { b }; if b == 0 || a == b && a >= s.len() { continue } all.push(V::text(&s[end..a])); end = b }
                all.push(V::text(&s[end..]));
                // Empty ones at the end are left out, unless a number of them was asked for.
                if most == 0 { while all.len() > 1 && matches!(all.last(), Some(V::Str(s)) if s.is_empty()) { all.pop(); } }
                if name == "split" { List::array(Ty::Class("String"), all) } else { stream(Of::Any, all) }
            }
            _ => return Ok(None),
        },
        Obj::Matcher(c) => {
            let mut c = c.borrow_mut();
            let group = |c: &Matching, i: i32| -> Run<Option<(usize, usize)>> { let Some(g) = &c.now else { return thrown("IllegalStateException", "No match found") }; if i < 0 || i as usize >= g.len() { return thrown("IndexOutOfBoundsException", format!("No group {i}")) } Ok(g[i as usize]) };
            match (name, args.len()) {
                ("matches", 0) => { c.now = c.p.groups_of_all(&c.text); V::Bool(c.now.is_some()) }
                ("lookingAt", 0) => { c.now = c.p.groups_from(&c.text, 0).filter(|g| g[0].is_some_and(|g| g.0 == 0)); V::Bool(c.now.is_some()) }
                ("find", 0 | 1) => { if args.len() == 1 { let i = int(0)?; c.at = byte(&c.text, i.max(0) as usize) } let (at, text) = (c.at, c.text.clone()); c.now = c.p.groups_from(&text, at); if let Some((a, b)) = c.now.as_ref().and_then(|g| g[0]) { c.at = if a == b { b + text[b..].chars().next().map_or(1, char::len_utf8) } else { b } } V::Bool(c.now.is_some()) }
                ("group", 0 | 1) => { let i = if args.is_empty() { 0 } else { int(0)? }; group(&c, i)?.map_or(V::Null, |(a, b)| V::text(&c.text[a..b])) }
                ("namedGroup", 1) => { let n = args[0].str()?; let Some(i) = c.p.group_named(&n) else { return argument(format!("No group with name <{n}>")) }; group(&c, i as i32)?.map_or(V::Null, |(a, b)| V::text(&c.text[a..b])) }
                ("start" | "end", 0 | 1) => { let i = if args.is_empty() { 0 } else { int(0)? }; group(&c, i)?.map_or(V::Int(-1), |(a, b)| V::Int(units(&c.text[..if name == "start" { a } else { b }]) as i32)) }
                ("groupCount", 0) => V::Int(c.p.groups as i32), ("reset", 0) => { c.at = 0; c.now = None; drop(c); on.clone() } ("pattern", 0) => V::obj(Obj::Pattern(c.p.clone(), c.name.clone())),
                ("replaceAll" | "replaceFirst", 1) => {
                    let with = Replacement::new(&args[0].str()?, &c.p).or_else(|e| argument(e.reason))?;
                    let (mut out, mut end, mut done) = (String::new(), 0, false);
                    c.p.each(&c.text, |g| { if done && name == "replaceFirst" || !limits::fits(with.size(g)) { return } let all = g.get(0).expect("the whole match"); out.push_str(&c.text[end..all.start()]); with.write(g, &mut out); end = all.end(); done = true });
                    out.push_str(&c.text[end..]);
                    V::text(out)
                }
                _ => return Ok(None),
            }
        }
        // Whatever the method of the interface is called.
        Obj::Fun(f) => match (name, args.len()) {
            ("reversed", 0) => fun(Fun::Turned(Some(on.clone()))), ("thenComparing", 1 | 2) => { let by = if args.len() == 2 || matches!(&args[0], V::Obj(o) if match &**o { Obj::Fun(Fun::Own(i, _)) => m.program.functions[*i].takes.len() == 1, Obj::Fun(Fun::Ref(c, n)) => !is_static(c, n, 2) && !["compareTo", "compareToIgnoreCase"].contains(&n.as_str()), _ => false }) { fun(Fun::By(args[0].clone(), args.get(1).cloned())) } else { args[0].clone() }; fun(Fun::Then(on.clone(), by)) }
            ("thenComparingInt" | "thenComparingLong" | "thenComparingDouble", 1) => fun(Fun::Then(on.clone(), fun(Fun::By(args[0].clone(), None)))),
            ("apply" | "test" | "accept" | "get" | "compare" | "applyAsInt" | "applyAsLong" | "applyAsDouble" | "run", _) => { let _ = f; m.call(on, args.to_vec())? }
            _ => return Ok(None),
        },
        Obj::Iter(all) => match (name, args.len()) {
            ("hasNext", 0) => V::Bool(all.borrow().more()), ("next", 0) => all.borrow_mut().next()?,
            ("forEachRemaining", 1) => { for v in on.items()? { m.call(&args[0], vec![v])?; } V::Null } ("remove", 0) => { all.borrow_mut().remove()?; V::Null } _ => return Ok(None),
        },
        Obj::Entry(k, v, d) => match (name, args.len()) { ("getKey", 0) => k.clone(), ("getValue", 0) => { let now = d.as_ref().and_then(|d| d.get(k)); now.unwrap_or_else(|| v.borrow().clone()) } ("setValue", 1) => { if let Some(d) = d { d.write(k.clone(), args[0].clone())?; } v.replace(args[0].clone()) } _ => return Ok(None) },
        Obj::Stream(_) => { if ["toString", "equals", "hashCode"].contains(&name) { return Ok(None) } let s = taken(on)?; on_stream(m, s, on, name, args)? }
        Obj::Optional(v) => match (name, args.len()) {
            ("isPresent", 0) => V::Bool(v.is_some()), ("get" | "getAsInt" | "getAsLong" | "getAsDouble", 0) => v.clone().ok_or(()).or_else(|()| thrown("NoSuchElementException", "No value present"))?, ("orElse", 1) => v.clone().unwrap_or_else(|| args[0].clone()), ("orElseGet", 1) => match v { Some(v) => v.clone(), None => m.call(&args[0], vec![])? },
            ("orElseThrow", 0) => v.clone().ok_or(()).or_else(|()| thrown("NoSuchElementException", "No value present"))?, ("orElseThrow", 1) => match v { Some(v) => v.clone(), None => { let v = m.call(&args[0], vec![])?; return match &v { V::Obj(o) if let Obj::Error(t) = &**o => Err(t.clone()), v => v.wrong("java.lang.Throwable") } } },
            ("ifPresent", 1) => { if let Some(v) = v { m.call(&args[0], vec![v.clone()])?; } V::Null } ("map", 1) => V::obj(Obj::Optional(match v { Some(v) => Some(m.call(&args[0], vec![v.clone()])?).filter(|v| !v.is_null()), None => None })), ("filter", 1) => match v { Some(x) if !m.call(&args[0], vec![x.clone()])?.bool()? => V::obj(Obj::Optional(None)), _ => on.clone() },
            ("flatMap", 1) => match v { Some(v) => m.call(&args[0], vec![v.clone()])?, None => on.clone() }, _ => return Ok(None),
        },
        Obj::Stats(s) => { let real = |n: f64| match s.of { Of::Int => V::Int(n as i32), Of::Long => V::Long(n as i64), _ => V::Double(n) }; match (name, args.len()) { ("getCount", 0) => V::Long(s.n), ("getSum", 0) => if s.of == Of::Double { V::Double(s.sum) } else { V::Long(s.sum as i64) }, ("getAverage", 0) => V::Double(if s.n == 0 { 0.0 } else { s.sum / s.n as f64 }), ("getMin", 0) => real(s.low), ("getMax", 0) => real(s.high), _ => return Ok(None) } }
        Obj::Time(t) => return time::method(m, on, t, name, args),
        Obj::Point(p) => match (name, args.len()) { ("getLat" | "lat", 0) => V::Double(p.lat), ("getLon" | "lon", 0) => V::Double(p.lon), _ => return Ok(None) },
        Obj::Big(n) => {
            let big = |i: usize| -> Run<i128> { match &args[i] { V::Obj(o) if let Obj::Big(n) = &**o => Ok(*n), v => v.wrong("java.math.BigInteger") } };
            let over = || thrown("ArithmeticException", "a number that's too large");
            let to = |n: Option<i128>| n.map_or_else(over, |n| Ok(V::obj(Obj::Big(n))));
            match (name, args.len()) { ("longValue", 0) => V::Long(*n as i64), ("intValue", 0) => V::Int(*n as i32), ("doubleValue", 0) => V::Double(*n as f64), ("add", 1) => to(n.checked_add(big(0)?))?, ("subtract", 1) => to(n.checked_sub(big(0)?))?, ("multiply", 1) => to(n.checked_mul(big(0)?))?, ("divide", 1) => { if big(0)? == 0 { return thrown("ArithmeticException", "BigInteger divide by zero") } to(n.checked_div(big(0)?))? } ("mod" | "remainder", 1) => { let d = big(0)?; if d == 0 { return thrown("ArithmeticException", "BigInteger divide by zero") } to(Some(if name == "mod" { n.rem_euclid(d) } else { n % d }))? } ("negate", 0) => to(n.checked_neg())?, ("abs", 0) => to(n.checked_abs())?, ("pow", 1) => to(n.checked_pow(int(0)?.max(0) as u32))?, ("signum", 0) => V::Int(n.signum() as i32), ("compareTo", 1) => return order(n.cmp(&big(0)?)).map(Some), ("max", 1) => to(Some((*n).max(big(0)?)))?, ("min", 1) => to(Some((*n).min(big(0)?)))?, _ => return Ok(None) }
        }
        Obj::Error(t) => match (name, args.len()) { ("getMessage" | "getLocalizedMessage", 0) => if t.why == "null" { V::Null } else { V::text(&t.why) }, _ => return Ok(None) },
        Obj::Collector(_) | Obj::Thing(_) => return Ok(None),
    }))
}
