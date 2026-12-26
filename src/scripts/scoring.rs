//! What scripts can call besides the language itself: scores from vectors, from how far something is, and from chance.
use super::records::{self, Records};
use crate::dates;
use crate::geo::{self, Point};
use crate::ingest::fields::Place;
use crate::mapping;
use crate::painless::{Host, List, Metadata, Obj, Rules, Run, Thrown, Time, Ty, V, argument, thrown, unsupported};
use crate::score::{duration, finish, java_hash, murmur3};
use crate::vectors::{Element, Space, Vector, Wrong};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

const TEXT: Ty = Ty::Class("String");
const D: Ty = Ty::Double;
const DATE: &[Ty] = &[TEXT, TEXT, TEXT, D, Ty::Def];
pub const CALLS: [(&str, &[Ty]); 18] = [
    ("saturation", &[D, D]), ("sigmoid", &[D, D, D]), ("randomScore", &[Ty::Int]), ("randomScore", &[Ty::Int, TEXT]), ("cosineSimilarity", &[Ty::Def, TEXT]), ("dotProduct", &[Ty::Def, TEXT]), ("l1norm", &[Ty::Def, TEXT]), ("l2norm", &[Ty::Def, TEXT]), ("hamming", &[Ty::Def, TEXT]),
    ("decayNumericLinear", &[D; 5]), ("decayNumericExp", &[D; 5]), ("decayNumericGauss", &[D; 5]), ("decayDateLinear", DATE), ("decayDateExp", DATE), ("decayDateGauss", DATE), ("decayGeoLinear", DATE), ("decayGeoExp", DATE), ("decayGeoGauss", DATE),
];

/// What a script that's running can reach.
pub struct Here { pub records: Option<Rc<Records>>, /** The record that it changes. */ pub ctx: RefCell<Option<V>>, pub emitted: RefCell<Vec<V>>, /** The type of the runtime field it gives values for, and its name. */ emits: Option<(&'static str, String)>, /** Vectors it compared others with before. */ asked: RefCell<Vec<(V, Space, Rc<Asked>)>> }
/// A vector as it was given, and the same one with a length of 1.
pub struct Asked { plain: Vector, unit: Option<Vec<f32>> }

impl Here { pub fn new(records: Option<Rc<Records>>, emits: Option<(&'static str, String)>) -> Self { Here { records, ctx: RefCell::default(), emitted: RefCell::default(), emits, asked: RefCell::default() } } }
/// The most values that a script may give for a record, and the most characters in them.
const MOST: usize = 100;
const LONGEST: usize = 1 << 20;

fn half() -> Thrown { Thrown { class: "IllegalArgumentException", why: "hamming distance is only supported for byte or bit vectors".into() } }

impl Host for Here {
    fn call(&self, name: &str, args: &[V]) -> Run<V> {
        let n = |i: usize| args[i].double();
        if let Some(ctx) = &*self.ctx.borrow() {
            if name == "metadata" { return Ok(V::thing(Metadata(ctx.clone()))) }
            if let V::Map(d) = ctx && matches!(d.rules, Some(Rules::Ingest | Rules::Frozen)) { let f = V::thing(Place::new(d, &args[0])?); let V::Obj(o) = &f else { return Ok(f) }; return match &**o { Obj::Thing(t) if name == "$" => t.call("get", &args[1..]).unwrap_or(Ok(V::Null)), _ => Ok(f) } }
            return unsupported(format!("[{name}] in scripts that change records; use [ctx._source]"));
        }
        if name == "emit" { return self.emit(args).map(|()| V::Null) }
        if name == "parse" { return self.parse(&args[0]) }
        let Some(r) = &self.records else { return argument(format!("[{name}] needs a record")) };
        Ok(match name {
            "field" => r.field(&args[0].str()?)?,
            "$" => { let f = r.field(&args[0].str()?)?; let V::Obj(o) = &f else { return Ok(f) }; let Obj::Thing(t) = &**o else { return Ok(f) }; match t.call("get", &args[1..]) { Some(v) => v?, None => return argument(format!("dynamic method [{}, get/1] not found", t.class())) } }
            "saturation" => V::Double(n(0)? / (n(1)? + n(0)?)),
            "sigmoid" => { let a = n(2)?; let v = n(0)?.powf(a); V::Double(v / (n(1)?.powf(a) + v)) }
            "randomScore" => self.random(r, args)?,
            "cosineSimilarity" | "dotProduct" | "l1norm" | "l2norm" | "hamming" => {
                if args[0].is_null() { return thrown("NullPointerException", "Cannot invoke \"Object.getClass()\" because \"queryVector\" is null") }
                let (stored, space, nth) = r.vector(&args[1].str()?)?;
                if name == "hamming" && space.has_decimals() { return Err(half()) }
                let Some(v) = stored.get(r.doc_id(), nth) else { return records::empty_vector() };
                let q = self.asked(&args[0], space)?;
                V::Double(measure(name, &q, &v, space.element == Element::Bit)?)
            }
            n if n.starts_with("decay") => V::Double(decay(n, args)?),
            _ => return unsupported(format!("[{name}] in scripts")),
        })
    }
}

impl Here {
    fn emit(&self, args: &[V]) -> Run<()> {
        let Some((ty, field)) = &self.emits else { return argument("[emit] is only for runtime fields") };
        let mut all = self.emitted.borrow_mut();
        let v = match (*ty, args) {
            ("composite", [name, v]) => List::fixed(vec![name.clone(), v.clone()]),
            ("composite", [V::Null]) => return crate::painless::nothing("entrySet"),
            ("geo_point", [lat, lon]) => V::obj(Obj::Point(Point { lat: lat.double()?, lon: lon.double()? })),
            ("keyword", [V::Null]) => return thrown("NullPointerException", "Cannot invoke \"String.length()\" because \"v\" is null"),
            ("ip", [V::Null]) => return thrown("NullPointerException", "Cannot invoke \"String.length()\" because \"ipString\" is null"),
            (_, args) => args[0].clone(),
        };
        let most = |n: usize, what: &str, most: usize| argument(format!("Runtime field [{field}] is emitting [{n}] {what} while the maximum number of values allowed is [{most}]"));
        if !["boolean", "composite"].contains(ty) && all.len() >= MOST { return most(all.len() + 1, "values", MOST) }
        if *ty == "ip" { crate::ip::parse(&v.str()?).or_else(|e| argument(e.reason))?; }
        if *ty == "keyword" { let long = all.iter().chain([&v]).map(|v| v.str().map_or(0, |s| s.encode_utf16().count())).sum(); if long > LONGEST { return most(long, "characters", LONGEST) } }
        all.push(v);
        Ok(())
    }
    /// A date's text as milliseconds, in the format of the runtime field.
    fn parse(&self, v: &V) -> Run<V> {
        let field = self.emits.as_ref().and_then(|(_, f)| self.records.as_ref()?.mapping.field(f));
        let own = match field.as_ref().map(|f| &f.ty) { Some(crate::mapping::Type::Date(own)) => own.clone(), _ => crate::dates::default_formats() };
        if v.is_null() { return crate::painless::nothing("toString") }
        match crate::dates::parse(&v.to_string(), &own) { Some(m) => Ok(V::Long(m.ms)), None => argument(format!("failed to parse date field [{v}]")) }
    }
    fn random(&self, r: &Rc<Records>, args: &[V]) -> Run<V> {
        let seed = args[0].int()?;
        let salt = java_hash(&r.index.name) << 10;
        let seed = finish((seed ^ salt) as u32);
        let field = args.get(1).map(V::str).transpose()?;
        let of = r.doc();
        let V::Obj(o) = &of else { return Ok(V::Double(0.0)) };
        let Obj::Thing(t) = &**o else { return Ok(V::Double(0.0)) };
        // Without a field, Elasticsearch goes by where the record is in its files, which isn't the same for long.
        let v = t.call("get", &[V::text(field.as_deref().unwrap_or(mapping::SEQ))]).unwrap_or(Ok(V::Null))?;
        let first = v.items()?.into_iter().next();
        let hash = first.map_or(seed, |v| murmur3(v.to_string().as_bytes(), seed));
        Ok(V::Double(f64::from((hash & 0x00FF_FFFF) as f32 / (1 << 24) as f32)))
    }
    fn asked(&self, v: &V, space: Space) -> Run<Rc<Asked>> {
        if let Some((_, _, a)) = self.asked.borrow().iter().find(|(o, s, _)| *s == space && o.is(v)) { return Ok(a.clone()) }
        let a = Rc::new(Asked::new(read(v, space)?));
        self.asked.borrow_mut().push((v.clone(), space, a.clone()));
        Ok(a)
    }
}
impl Asked {
    fn new(plain: Vector) -> Asked { let unit = if let Vector::Floats(f) = &plain { let long = records::magnitude(&plain, false); Some(f.iter().map(|x| x / long).collect()) } else { None }; Asked { plain, unit } }
}

/// The vector a script compares those of a field with.
fn read(v: &V, space: Space) -> Run<Vector> {
    let bits = space.element == Element::Bit;
    let say = |w: Wrong| match w { Wrong::Dims(n) => argument(format!("The query vector has a different number of dimensions [{n}] than the document vectors [{}].", space.dims)), Wrong::Parse(why) | Wrong::Value(why) => argument(why) };
    match v {
        V::Str(s) if !space.has_decimals() => space.read(&Value::String(s.to_string()), true).or_else(say),
        V::List(l) => {
            let all = l.all.borrow();
            let numbers = all.iter().map(V::double).collect::<Run<Vec<f64>>>()?;
            // One number for each bit, rather than for each eight of them.
            if bits && numbers.len() == space.dims { return Ok(Vector::Floats(numbers.iter().map(|n| *n as f32).collect())) }
            if space.element.whole() { let json = numbers.iter().map(|n| Value::from(*n)).collect(); return space.read(&json, true).or_else(say) }
            if numbers.len() != space.dims { return say(Wrong::Dims(numbers.len())) }
            Ok(Vector::Floats(numbers.iter().map(|n| *n as f32).collect()))
        }
        v => argument(format!("Unsupported input object for {} vectors: {}", if space.has_decimals() { "float" } else { "byte" }, v.class())),
    }
}
/// The same for a vector that's by itself.
pub fn plain(q: &V, of: &Vector) -> Run<Vector> {
    let V::List(l) = q else { return argument(format!("Cannot use vector [{q}] with class [{}] as query vector, must be float[], byte[], or List", q.class())) };
    let numbers = l.all.borrow().iter().map(V::double).collect::<Run<Vec<f64>>>()?;
    if numbers.len() != of.len() { return argument(format!("The query vector has a different number of dimensions [{}] than the document vectors [{}].", numbers.len(), of.len())) }
    Ok(match of { Vector::Floats(_) => Vector::Floats(numbers.iter().map(|n| *n as f32).collect()), Vector::Bytes(_) => Vector::Bytes(numbers.iter().map(|n| *n as i8).collect()) })
}
pub fn compare(name: &str, q: &Vector, v: &Vector) -> Run<f64> { measure(match name { "l1Norm" => "l1norm", "l2Norm" => "l2norm", n => n }, &Asked::new(q.clone()), v, false) }

fn measure(name: &str, q: &Asked, v: &Vector, bits: bool) -> Run<f64> {
    if bits && name == "cosineSimilarity" { return thrown("UnsupportedOperationException", "cosineSimilarity is not supported for bit vectors.") }
    let differ = |a: &[i8], b: &[i8]| f64::from(a.iter().zip(b).map(|(a, b)| (a ^ b).count_ones()).sum::<u32>());
    Ok(match (&q.plain, v) {
        (Vector::Floats(a), Vector::Floats(b)) => {
            let sum = |f: &dyn Fn(f64, f64) -> f64| a.iter().zip(b).map(|(a, b)| f(f64::from(*a), f64::from(*b))).sum::<f64>();
            match name {
                "dotProduct" => f64::from(crate::vectors::dot(a, b) as f32),
                "cosineSimilarity" => f64::from(crate::vectors::dot(q.unit.as_ref().expect("it has decimals"), b) as f32) / f64::from(records::magnitude(v, false)),
                "l1norm" => sum(&|a, b| f64::from((a - b).abs() as f32)), "l2norm" => f64::from(sum(&|a, b| (a - b) * (a - b)) as f32).sqrt(), _ => return Err(half()),
            }
        }
        (Vector::Bytes(a), Vector::Bytes(b)) if bits => match name { "dotProduct" => f64::from(a.iter().zip(b).map(|(a, b)| (a & b).count_ones()).sum::<u32>()), "l2norm" => differ(a, b).sqrt(), _ => differ(a, b) },
        (Vector::Floats(a), Vector::Bytes(b)) if bits => match name {
            "dotProduct" => a.iter().enumerate().filter(|(i, _)| b[i / 8] as u8 >> (7 - i % 8) & 1 == 1).map(|(_, x)| f64::from(*x)).sum(),
            _ => return argument(format!("The query vector has a different number of dimensions [{}] than the document vectors [{}].", a.len() * 8, b.len() * 8)),
        },
        (Vector::Bytes(a), Vector::Bytes(b)) => {
            let sum = |f: &dyn Fn(i32, i32) -> i32| a.iter().zip(b).map(|(a, b)| i64::from(f(i32::from(*a), i32::from(*b)))).sum::<i64>() as f64;
            match name { "dotProduct" => sum(&|a, b| a * b), "cosineSimilarity" => sum(&|a, b| a * b) / f64::from(records::magnitude(&q.plain, false) * records::magnitude(v, false)), "l1norm" => sum(&|a, b| (a - b).abs()), "l2norm" => sum(&|a, b| (a - b) * (a - b)).sqrt(), _ => differ(a, b) }
        }
        _ => return argument("these vectors can't be compared"),
    })
}

/// How a score goes down with the distance from an origin.
fn decay(name: &str, args: &[V]) -> Run<f64> {
    let text = |i: usize| args[i].str();
    let rest = name.trim_start_matches("decay");
    let (what, shape) = ["Numeric", "Date", "Geo"].iter().find_map(|w| rest.strip_prefix(w).map(|s| (*w, s))).unwrap_or(("Numeric", rest));
    let down = args[3].double()?;
    let (far, scale, offset) = match what {
        "Numeric" => ((args[4].double()? - args[0].double()?).abs(), args[1].double()?, args[2].double()?),
        "Geo" => {
            let long = |i: usize| -> Run<f64> { geo::length(&Value::String(text(i)?.to_string()), 1.0).or_else(|e| argument(e.reason)) };
            let origin = geo::point(&Value::String(text(0)?.to_string()), true).or_else(|e| argument(e.reason))?;
            let Some(p) = records::point(&args[4]) else { return if args[4].is_null() { crate::painless::nothing("lat") } else { args[4].wrong("org.elasticsearch.common.geo.GeoPoint") } };
            (geo::distance(origin, p), long(1)?, long(2)?)
        }
        _ => {
            let time = |i: usize, name: &str| -> Run<f64> { let s = text(i)?; if &*s == "0" { return Ok(0.0) } duration(&s).map_or_else(|| argument(format!("failed to parse setting [{name}] with value [{s}] as a time value: unit is missing or unrecognized")), Ok) };
            let origin = text(0)?;
            let at = dates::parse_math(&origin, &dates::default_formats(), chrono::Utc::now().timestamp_millis(), false).or_else(|e| argument(e.reason))?.ms;
            let V::Obj(o) = &args[4] else { return if args[4].is_null() { crate::painless::nothing("toInstant") } else { args[4].wrong("java.time.ZonedDateTime") } };
            let Obj::Time(Time::Zoned(z)) = &**o else { return args[4].wrong("java.time.ZonedDateTime") };
            ((z.millis() - at).abs() as f64, time(1, "scale")?, time(2, "offset")?)
        }
    };
    let far = (far - offset).max(0.0);
    Ok(match shape { "Linear" => { let s = scale / (1.0 - down); ((s - far) / s).max(0.0) } "Exp" => (down.ln() / scale * far).exp(), _ => (0.5 * far * far / (0.5 * scale * scale / down.ln())).exp() })
}
