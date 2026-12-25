//! Shapes on the map: reading and writing them as GeoJSON and WKT, and whether two of them touch, or one is in the other.
//!
//! The corners of a shape are snapped to the same grid of 2^32 by 2^32 squares as points are, and from then on everything
//! is worked out with whole numbers, so there's no rounding. A shape that crosses the date line goes on past the edge of the
//! grid, and is compared with others both there and one time around the world.
use crate::error::{EsError, Res};
use crate::geo::{Circle, LAT, LON, Point, Square, col, row};
use crate::numbers::java_number;
use serde_json::{Value, json};

/// A place as it was written: its longitude, latitude and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct P { pub x: f64, pub y: f64, pub z: Option<f64> }
fn p(x: f64, y: f64) -> P { P { x, y, z: None } }
type Rings = Vec<Vec<P>>;
#[derive(Clone, Debug, PartialEq)]
pub enum Shape { Point(P), Line(Vec<P>), Polygon(Rings), Points(Vec<P>), Lines(Vec<Vec<P>>), Polygons(Vec<Rings>), All(Vec<Shape>),
    /// Left, top, right and bottom.
    Box([f64; 4]),
    /// With its radius in metres.
    Circle(P, f64),
}
impl Shape {
    /// The third number of one of its places, if any has one.
    fn height(&self) -> Option<f64> {
        let first = |l: &[P]| l.iter().find_map(|p| p.z);
        match self { Shape::Point(p) | Shape::Circle(p, _) => p.z, Shape::Line(l) | Shape::Points(l) => first(l), Shape::Polygon(l) | Shape::Lines(l) => l.iter().find_map(|l| first(l)), Shape::Polygons(l) => l.iter().flatten().find_map(|l| first(l)), Shape::All(l) => l.iter().find_map(Shape::height), Shape::Box(_) => None }
    }
    pub fn name(&self) -> &'static str {
        match self { Shape::Point(_) => "Point", Shape::Line(_) => "LineString", Shape::Polygon(_) => "Polygon", Shape::Points(_) => "MultiPoint", Shape::Lines(_) => "MultiLineString", Shape::Polygons(_) => "MultiPolygon", Shape::All(_) => "GeometryCollection", Shape::Box(_) => "Envelope", Shape::Circle(..) => "Circle" }
    }
    pub fn json(&self) -> Value {
        let at = |p: &P| match p.z { Some(z) => json!([p.x, p.y, z]), None => json!([p.x, p.y]) };
        let list = |l: &[P]| -> Value { l.iter().map(at).collect() };
        let rings = |r: &Rings| -> Value { r.iter().map(|r| list(r)).collect() };
        if let Shape::All(l) = self { return json!({"type": self.name(), "geometries": l.iter().map(Shape::json).collect::<Vec<_>>()}) }
        let mut out = json!({"type": self.name(), "coordinates": match self {
            Shape::Point(p) | Shape::Circle(p, _) => at(p), Shape::Line(l) | Shape::Points(l) => list(l), Shape::Polygon(r) | Shape::Lines(r) => rings(r), Shape::Polygons(l) => l.iter().map(rings).collect(),
            Shape::Box([left, top, right, bottom]) => json!([[left, top], [right, bottom]]), Shape::All(_) => Value::Null,
        }});
        if let Shape::Circle(_, r) = self { out["radius"] = json!(format!("{}m", java_number(*r))) }
        out
    }
    pub fn text(&self) -> String {
        let at = |p: &P| [Some(p.x), Some(p.y), p.z].into_iter().flatten().map(java_number).collect::<Vec<_>>().join(" ");
        let list = |l: &[P]| format!("({})", l.iter().map(at).collect::<Vec<_>>().join(", "));
        let rings = |r: &Rings| format!("({})", r.iter().map(|r| list(r)).collect::<Vec<_>>().join(", "));
        match self {
            Shape::Point(p) => format!("POINT ({})", at(p)),
            Shape::Line(l) => format!("LINESTRING {}", list(l)),
            Shape::Points(l) => format!("MULTIPOINT {}", list(l)),
            Shape::Polygon(r) => format!("POLYGON {}", rings(r)),
            Shape::Lines(l) => format!("MULTILINESTRING ({})", l.iter().map(|l| list(l)).collect::<Vec<_>>().join(",")),
            Shape::Polygons(l) => format!("MULTIPOLYGON ({})", l.iter().map(rings).collect::<Vec<_>>().join(",")),
            Shape::All(l) => format!("GEOMETRYCOLLECTION ({})", l.iter().map(Shape::text).collect::<Vec<_>>().join(",")),
            Shape::Box([left, top, right, bottom]) => format!("BBOX ({})", [left, right, top, bottom].map(|n| java_number(*n)).join(", ")),
            Shape::Circle(p, r) => format!("CIRCLE ({} {})", at(p), java_number(*r)),
        }
    }
}

// ---- reading ----

fn bad(why: impl Into<String>) -> EsError { EsError::bad(why) }
/// Whether polygons are closed for those who forgot, and how they were written.
#[derive(Clone, Copy, Debug, Default)]
pub struct How { pub close: bool,
    /// Whether the outsides of polygons are written clockwise, in GeoJSON that doesn't say.
    pub clockwise: bool,
}

fn line(l: Vec<P>) -> Res<Vec<P>> { if l.len() < 2 { Err(bad("at least 2 line points required")) } else { Ok(l) } }
fn ring(mut l: Vec<P>, how: How) -> Res<Vec<P>> {
    let closed = |l: &[P]| l.first().zip(l.last()).is_some_and(|(a, b)| a.x == b.x && a.y == b.y);
    if how.close && l.len() > 2 && !closed(&l) { l.push(l[0]) }
    if l.len() < 4 { return Err(bad("at least 4 polygon points required")) }
    if !closed(&l) { let (a, b, n) = (l[0], l[l.len() - 1], l.len() - 1); return Err(bad(format!("first and last points of the linear ring must be the same (it must close itself): x[0]={} x[{n}]={} y[0]={} y[{n}]={}", java_number(a.x), java_number(b.x), java_number(a.y), java_number(b.y)))) }
    Ok(l)
}
fn boxed(left: f64, right: f64, top: f64, bottom: f64) -> Res<Shape> {
    if top < bottom { return Err(bad("max y cannot be less than min y")) }
    for (name, v, most) in [("longitude", left, 180.0), ("longitude", right, 180.0), ("latitude", top, 90.0), ("latitude", bottom, 90.0)] { if v.is_nan() || v.abs() > most { return Err(bad(format!("invalid {name} {}; must be between -{most:?} and {most:?}", java_number(v)))) } }
    Ok(Shape::Box([left, top, right, bottom]))
}

/// From text such as "POINT (1 2)". What comes after it is ignored, as Elasticsearch does.
pub fn wkt(s: &str) -> Res<Shape> { wkt_as(s, How { close: false, clockwise: false }) }
pub fn wkt_as(s: &str, how: How) -> Res<Shape> { Reader { s, at: 0, how }.shape() }
struct Reader<'a> { s: &'a str, at: usize, how: How }
impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<&'a str> {
        let rest = self.s[self.at..].trim_start_matches(|c: char| c.is_whitespace());
        self.at = self.s.len() - rest.len();
        let c = rest.chars().next()?;
        let is_word = |c: char| c.is_alphanumeric() || "+-.".contains(c);
        let n = if is_word(c) { rest.find(|c| !is_word(c)).unwrap_or(rest.len()) } else { c.len_utf8() };
        self.at += n;
        Some(&rest[..n])
    }
    fn peek(&mut self) -> Option<&'a str> { let at = self.at; let t = self.next(); self.at = at; t }
    fn wrong(&self, wanted: &str, found: Option<&str>) -> EsError { EsError::new(400, "parse_exception", format!("expected {wanted} but found: {}", match found { None => "END-OF-STREAM".into(), Some(t) if t.len() == 1 && !t.chars().all(char::is_alphanumeric) => format!("'{t}'"), Some(t) => t.into() })) }
    /// Whether there's something, or it says EMPTY.
    fn open(&mut self) -> Res<bool> {
        let mut t = self.next();
        if t.is_some_and(|t| ["Z", "M", "ZM"].iter().any(|z| t.eq_ignore_ascii_case(z))) { t = self.next() }
        match t { Some("(") => Ok(true), Some(t) if t.eq_ignore_ascii_case("EMPTY") => Ok(false), t => Err(self.wrong("EMPTY or (", t)) }
    }
    fn number(&mut self) -> Res<f64> { let t = self.next(); t.filter(|t| !t.to_ascii_lowercase().contains("inf")).and_then(|t| t.parse().ok()).ok_or_else(|| self.wrong("number", t)) }
    fn comma(&mut self) -> Res<()> { match self.next() { Some(",") => Ok(()), t => Err(self.wrong(",", t)) } }
    /// Things with commas between them, up to the bracket that closes them.
    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Res<T>) -> Res<Vec<T>> {
        let mut out = vec![];
        loop { out.push(one(self)?); match self.next() { Some(",") => {} Some(")") => return Ok(out), t => return Err(self.wrong(", or )", t)) } }
    }
    fn at(&mut self) -> Res<P> {
        let (x, y) = (self.number()?, self.number()?);
        Ok(P { x, y, z: if self.peek().is_some_and(|t| ![",", ")"].contains(&t)) { Some(self.number()?) } else { None } })
    }
    fn places(&mut self) -> Res<Vec<P>> { if self.open()? { self.list(Self::at) } else { Ok(vec![]) } }
    fn polygon(&mut self) -> Res<Rings> { let how = self.how; let rings = if self.open()? { self.list(Self::places)? } else { vec![vec![]] }; rings.into_iter().map(|r| ring(r, how)).collect() }
    fn shape(&mut self) -> Res<Shape> {
        let t = self.next();
        let name = t.filter(|t| t.starts_with(char::is_alphabetic)).ok_or_else(|| self.wrong("word", t))?.to_lowercase();
        Ok(match name.as_str() {
            "point" => Shape::Point(if self.open()? { let mut l = self.list(Self::at)?; if l.len() > 1 { return Err(self.wrong(")", Some(","))) } l.remove(0) } else { p(0.0, 0.0) }),
            "linestring" => Shape::Line(line(self.places()?)?),
            "polygon" => Shape::Polygon(self.polygon()?),
            "multipoint" => Shape::Points(self.places()?),
            "multilinestring" => Shape::Lines(if self.open()? { self.list(|r| line(r.places()?))? } else { vec![] }),
            "multipolygon" => Shape::Polygons(if self.open()? { self.list(Self::polygon)? } else { vec![] }),
            "geometrycollection" => Shape::All(if self.open()? { self.list(Self::shape)? } else { vec![] }),
            "bbox" | "envelope" => {
                if !self.open()? { return Err(self.wrong("(", Some("EMPTY"))) }
                let left = self.number()?; self.comma()?;
                let right = self.number()?; self.comma()?;
                let top = self.number()?; self.comma()?;
                let bottom = self.number()?;
                match self.next() { Some(")") => boxed(left, right, top, bottom)?, t => return Err(self.wrong(")", t)) }
            }
            "circle" => { if !self.open()? { return Err(self.wrong("(", Some("EMPTY"))) } let at = self.at()?; match (at.z, self.next()) { (Some(r), Some(")")) => Shape::Circle(P { z: None, ..at }, r), (_, t) => return Err(self.wrong(")", t)) } }
            _ => return Err(bad(format!("Unknown geometry type: {name}"))),
        })
    }
}

/// From GeoJSON or WKT.
pub fn read(v: &Value, how: How) -> Res<Shape> {
    let o = match v { Value::String(s) => return wkt_as(s, how), Value::Object(o) => o, _ => return Err(EsError::new(400, "parse_exception", "shape must be an object consisting of type and coordinates")) };
    let name = o.get("type").and_then(Value::as_str).ok_or_else(|| bad("Required [type]"))?;
    let kind = name.to_lowercase();
    let parse = |why: &str| EsError::new(400, "parse_exception", why);
    let flip = match o.get("orientation").filter(|v| !v.is_null()) { None => None, Some(v) => Some(left(v)?) };
    if flip.is_some() && !["polygon", "multipolygon"].contains(&kind.as_str()) { return Err(parse(&format!("parameter orientation is not supported for type {name}"))) }
    if o.contains_key("radius") && kind != "circle" { return Err(parse("field [radius] is supported for [circle] only")) }
    if kind == "geometrycollection" {
        let l = o.get("geometries").and_then(Value::as_array).ok_or_else(|| parse("geometries not included"))?;
        if l.is_empty() { return Err(bad("the list of shapes cannot be null or empty")) }
        return Ok(Shape::All(l.iter().map(|g| read(g, how)).collect::<Res<_>>()?))
    }
    let known = ["point", "linestring", "polygon", "multipoint", "multilinestring", "multipolygon", "envelope", "circle"];
    if !known.contains(&kind.as_str()) { return Err(bad(format!("No enum constant org.elasticsearch.geometry.ShapeType.{}", name.to_uppercase()))) }
    let at = o.get("coordinates").filter(|c| !c.is_null()).ok_or_else(|| parse("coordinates not included"))?;
    if kind.starts_with("multi") && at.as_array().is_some_and(Vec::is_empty) { return Err(bad("the list of shapes cannot be null or empty")) }
    let numbers = || parse("geo coordinates must be numbers");
    let place = |v: &Value| -> Res<P> {
        let n = v.as_array().ok_or_else(numbers)?.iter().map(|n| n.as_f64().ok_or_else(numbers)).collect::<Res<Vec<f64>>>()?;
        match n[..] { [x, y] => Ok(p(x, y)), [x, y, z] => Ok(P { x, y, z: Some(z) }), [] | [_] => Err(numbers()), _ => Err(EsError::new(400, "parse_exception", "geo coordinates greater than 3 dimensions are not supported")) }
    };
    fn list<T>(v: &Value, one: impl Fn(&Value) -> Res<T>) -> Res<Vec<T>> { v.as_array().ok_or_else(|| EsError::new(400, "parse_exception", "coordinates must be a list"))?.iter().map(one).collect() }
    let enough = |l: Vec<P>| if l.len() < 2 { Err(EsError::new(400, "exception", "not enough points to build a line")) } else { Ok(l) };
    let polygon = |v: &Value| -> Res<Rings> {
        let mut rings = list(v, |r| ring(list(r, place)?, how))?;
        if rings.is_empty() { return Err(parse("invalid LinearRing provided for type polygon. Linear ring must be an array of coordinates")) }
        // The other way around than usual: turned to what they'd be.
        if flip.unwrap_or(how.clockwise) { rings.iter_mut().for_each(|r| r.reverse()) }
        Ok(rings)
    };
    Ok(match kind.as_str() {
        "point" => Shape::Point(place(at)?),
        "linestring" => Shape::Line(enough(list(at, place)?)?),
        "multipoint" => Shape::Points(list(at, place)?),
        "multilinestring" => Shape::Lines(list(at, |l| enough(list(l, place)?))?),
        "polygon" => Shape::Polygon(polygon(at)?),
        "multipolygon" => Shape::Polygons(list(at, polygon)?),
        "envelope" => { let l = list(at, place)?; let [a, b] = l[..] else { return Err(parse(&format!("invalid number of points [{}] provided for geo_shape [envelope] when expecting an array of 2 coordinates", l.len()))) }; boxed(a.x, b.x, a.y.max(b.y), a.y.min(b.y))? }
        _ => Shape::Circle(P { z: None, ..place(at)? }, crate::geo::length(o.get("radius").ok_or_else(|| parse("field [radius] is required for [circle]"))?, 1.0)?),
    })
}
/// Which way around the outside of a polygon goes: whether it's clockwise.
pub fn left(v: &Value) -> Res<bool> {
    match v.as_str().map(str::to_lowercase).as_deref() { Some("right" | "counterclockwise" | "ccw") => Ok(false), Some("left" | "clockwise" | "cw") => Ok(true), _ => Err(bad(format!("Unknown orientation [{}]", v.as_str().map_or_else(|| v.to_string(), str::to_string)))) }
}

// ---- around the world ----

fn area(r: &[P]) -> f64 { let o = r[0]; r.windows(2).map(|w| (w[0].x - o.x) * (w[1].y - o.y) - (w[1].x - o.x) * (w[0].y - o.y)).sum() }
fn width(r: &[P]) -> (f64, f64) { r.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.x), b.max(p.x))) }

/// A polygon that crosses the date line or goes beyond the map, with its outside starting on it, and turned the right way:
/// `None` if there's no need for that.
fn unrolled(rings: &Rings, clockwise: bool) -> Res<Option<Rings>> {
    let (low, high) = width(&rings[0]);
    let off = rings.iter().flatten().any(|p| p.x.abs() > 180.0);
    if !off && (high - low <= 180.0 || high - low == 360.0) { return Ok(None) }
    let mut out = rings.clone();
    let turned = |r: &[P]| area(r) < 0.0;
    // Going the wrong way around, it's the short way, across the date line.
    if high - low > 180.0 && high - low != 360.0 && turned(&out[0]) != clockwise { for p in out.iter_mut().flatten() { if p.x < 0.0 { p.x += 360.0 } } }
    let (low, high) = width(&out[0]);
    if high - low > 360.0 { return Err(EsError::unsupported("a polygon that's wider than the world")) }
    let shift = ((low + 180.0) / 360.0).floor() * 360.0;
    for (i, r) in out.iter_mut().enumerate() {
        for p in r.iter_mut() { p.x -= shift; p.z = None }
        // A hole is somewhere in what it's a hole of.
        if i > 0 { let (a, b) = width(r); if a < low - shift && b + 360.0 <= high - shift { for p in r.iter_mut() { p.x += 360.0 } } }
        if turned(r) != (clockwise == (i == 0)) { r.reverse() }
    }
    Ok(Some(out))
}
/// The parts of a polygon on each side of the date line, for a polygon that's been unrolled.
fn cut(rings: &Rings, clockwise: bool) -> Vec<Rings> {
    let turn = |r: &[P], by: f64| -> Vec<P> { let n = r.len() - 1; (0..=n).map(|i| { let q = r[(i + 1) % n]; p(q.x - by, q.y) }).collect() };
    if width(&rings[0]).1 <= 180.0 { return vec![rings.iter().map(|r| turn(r, 0.0)).collect()] }
    // The pieces of each ring, from where it reaches the date line up to where it's back on it.
    struct Chain { points: Vec<P>, east: bool }
    let (mut chains, mut whole): (Vec<Chain>, Vec<(Vec<P>, bool)>) = (vec![], vec![]);
    for r in rings {
        let mut all: Vec<P> = vec![];
        for w in r.windows(2) {
            let (a, b) = (w[0], w[1]);
            all.push(a);
            if (a.x < 180.0) != (b.x < 180.0) && a.x != 180.0 && b.x != 180.0 { all.push(p(180.0, a.y + (180.0 - a.x) / (b.x - a.x) * (b.y - a.y))) }
        }
        let n = all.len();
        let side = |i: usize| if all[i].x == 180.0 { None } else { Some(all[i].x > 180.0) };
        // Where it goes from one side to the other.
        let mut last = (0..n).rev().find_map(side);
        let mut starts = vec![];
        for i in 0..n { if let Some(s) = side(i) { if last != Some(s) { starts.push((i, s)) } last = Some(s) } }
        if starts.is_empty() { whole.push((r.clone(), last == Some(true))); continue }
        for (k, (from, east)) in starts.iter().enumerate() {
            let to = starts[(k + 1) % starts.len()].0;
            let mut points = vec![all[(from + n - 1) % n]];
            let mut i = *from;
            loop { points.push(all[i]); if all[i].x == 180.0 && (i..i + n).map(|j| j % n).take_while(|j| *j != to).all(|j| all[j].x == 180.0) { break } i = (i + 1) % n; if i == to { break } }
            chains.push(Chain { points, east: *east });
        }
    }
    let mut out: Vec<(f64, bool, bool, Rings)> = vec![];
    for east in [false, true] {
        let mine: Vec<&Chain> = chains.iter().filter(|c| c.east == east).collect();
        // Every second stretch of the date line is inside.
        let mut ends: Vec<(f64, usize, bool)> = mine.iter().enumerate().flat_map(|(i, c)| [(c.points[0].y, i, true), (c.points[c.points.len() - 1].y, i, false)]).collect();
        ends.sort_by(|a, b| a.0.total_cmp(&b.0));
        let partner = |i: usize| -> usize { let at = ends.iter().position(|e| e.1 == i && !e.2).expect("every end is listed"); let other = &ends[at ^ 1]; other.1 };
        let mut done = vec![false; mine.len()];
        for (at, end) in ends.iter().enumerate() {
            if at % 2 == 1 { continue }
            // Begin with the piece that ends at this stretch.
            let first = if !end.2 { end.1 } else { ends[at + 1].1 };
            if done[first] { continue }
            let mut ring = vec![*mine[first].points.last().expect("not empty")];
            let mut i = partner(first);
            loop { done[i] = true; ring.extend(&mine[i].points); if i == first { break } i = partner(i); if done[i] && i != first { break } }
            if east { for p in &mut ring { p.x -= 360.0 } }
            out.push((end.0, east, false, vec![ring]));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1 != clockwise).cmp(&(b.1 != clockwise))));
    for (r, east) in whole {
        let ring = turn(&r, if east { 360.0 } else { 0.0 });
        let own = |c: &Rings| { let (grid, at) = (Ring::of(c[0].iter().map(snap)), snap(&ring[0])); grid.side(at) != Side::Out };
        let mut here = out.iter_mut().filter(|o| o.1 == east);
        if let Some(o) = here.find(|o| own(&o.3)) { o.3.push(ring) }
    }
    out.into_iter().map(|o| o.3).collect()
}
/// A line's parts between date lines: `None` if it's all on the map.
fn cut_line(l: &[P]) -> Res<Option<Vec<Vec<P>>>> {
    if l.iter().any(|p| p.y.abs() > 90.0) { return Err(EsError::unsupported("a line that goes past a pole")) }
    if l.iter().all(|p| p.x.abs() <= 180.0) { return Ok(None) }
    let mut shift = ((l[0].x + 180.0) / 360.0).floor() * 360.0;
    // On the edge of the map, it's on the side that the line goes to.
    let next = l.iter().map(|p| p.x).find(|x| *x != l[0].x).unwrap_or(l[0].x);
    if l[0].x - shift == -180.0 && next < l[0].x { shift -= 360.0 }
    let (mut out, mut part) = (vec![], vec![p(l[0].x - shift, l[0].y)]);
    for i in 1..l.len() {
        let (a, b) = (l[i - 1], l[i]);
        loop {
            let (low, high) = (shift - 180.0, shift + 180.0);
            let next = l[i..].iter().map(|q| q.x).find(|x| *x != a.x).unwrap_or(a.x);
            let edge = if b.x > high || a.x == high && next > high { high } else if b.x < low || a.x == low && next < low { low } else { break };
            if a.x != edge { let t = (edge - a.x) / (b.x - a.x); part.push(p(edge - shift, a.y + t * (b.y - a.y))) }
            let y = part.last().expect("not empty").y;
            if part.len() > 1 { out.push(std::mem::take(&mut part)) } else { part.clear() }
            shift += if edge == high { 360.0 } else { -360.0 };
            part.push(p(edge - shift, y));
        }
        part.push(p(b.x - shift, b.y));
    }
    out.push(part);
    Ok(Some(out))
}
impl Shape {
    /// As Elasticsearch shows it: on the map, and in two parts if it crosses the date line.
    pub fn shown(&self, clockwise: bool) -> Res<Shape> {
        let here = |q: &P| if q.x.abs() <= 180.0 && q.y.abs() <= 90.0 { *q } else { let a = Point { lat: q.y, lon: q.x }.around(); P { x: a.lon, y: a.lat, z: q.z } };
        let polygons = |l: &[Rings]| -> Res<Option<Vec<Rings>>> {
            let all = l.iter().map(|r| unrolled(r, clockwise)).collect::<Res<Vec<_>>>()?;
            if all.iter().all(Option::is_none) { return Ok(None) }
            Ok(Some(all.into_iter().zip(l).flat_map(|(u, r)| cut(&u.unwrap_or_else(|| r.iter().enumerate().map(|(i, r)| { let mut r = r.clone(); if (area(&r) < 0.0) != (clockwise == (i == 0)) { r.reverse() } r }).collect()), clockwise)).collect()))
        };
        let lines = |l: &[Vec<P>]| -> Res<Option<Vec<Vec<P>>>> {
            let all = l.iter().map(|l| cut_line(l)).collect::<Res<Vec<_>>>()?;
            if all.iter().all(Option::is_none) { return Ok(None) }
            Ok(Some(all.into_iter().zip(l).flat_map(|(c, l)| c.unwrap_or_else(|| vec![l.clone()])).collect()))
        };
        Ok(match self {
            Shape::Point(p) => Shape::Point(here(p)),
            Shape::Points(l) => Shape::Points(l.iter().map(here).collect()),
            Shape::Line(l) => match lines(std::slice::from_ref(l))? { None => self.clone(), Some(mut l) => if l.len() == 1 { Shape::Line(l.remove(0)) } else { Shape::Lines(l) } },
            Shape::Lines(l) => match lines(l)? { None => self.clone(), Some(mut l) => if l.len() == 1 { Shape::Line(l.remove(0)) } else { Shape::Lines(l) } },
            Shape::Polygon(r) => match polygons(std::slice::from_ref(r))? { None => self.clone(), Some(mut l) => if l.len() == 1 { Shape::Polygon(l.remove(0)) } else { Shape::Polygons(l) } },
            Shape::Polygons(l) => match polygons(l)? { None => self.clone(), Some(mut l) => if l.len() == 1 { Shape::Polygon(l.remove(0)) } else { Shape::Polygons(l) } },
            Shape::All(l) => Shape::All(l.iter().map(|s| s.shown(clockwise)).collect::<Res<_>>()?),
            Shape::Box(_) | Shape::Circle(..) => self.clone(),
        })
    }
}

// ---- on the grid ----

/// A column and a row.
type G = (i64, i64);
const AROUND: i64 = 1 << 32;
fn snap(p: &P) -> G { (col(p.x), row(p.y)) }
fn turn(a: G, b: G, c: G) -> i128 { i128::from(b.0 - a.0) * i128::from(c.1 - a.1) - i128::from(b.1 - a.1) * i128::from(c.0 - a.0) }
/// Whether a place that's in line with a segment is on it.
fn between(a: G, b: G, c: G) -> bool { c.0 >= a.0.min(b.0) && c.0 <= a.0.max(b.0) && c.1 >= a.1.min(b.1) && c.1 <= a.1.max(b.1) }
fn on(a: G, b: G, c: G) -> bool { between(a, b, c) && turn(a, b, c) == 0 }
/// Whether two segments have a place in common.
fn meet(a: G, b: G, c: G, d: G) -> bool {
    if a.0.max(b.0) < c.0.min(d.0) || c.0.max(d.0) < a.0.min(b.0) || a.1.max(b.1) < c.1.min(d.1) || c.1.max(d.1) < a.1.min(b.1) { return false }
    let (s, t, u, v) = (turn(a, b, c).signum(), turn(a, b, d).signum(), turn(c, d, a).signum(), turn(c, d, b).signum());
    s * t <= 0 && u * v <= 0
}
/// Whether two segments go through each other, rather than only touch.
fn cross(a: G, b: G, c: G, d: G) -> bool { turn(a, b, c).signum() * turn(a, b, d).signum() < 0 && turn(c, d, a).signum() * turn(c, d, b).signum() < 0 }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side { In, Edge, Out }
/// Places in a row. Of a polygon, the last one is the first one again.
#[derive(Clone, Debug)]
pub struct Ring { at: Vec<G>, low: G, high: G,
    /// For long ones: which of its segments are in each of so many layers.
    layers: Vec<Vec<u32>>,
}
impl Ring {
    fn of(at: impl Iterator<Item = G>) -> Ring {
        let mut at: Vec<G> = at.collect();
        at.dedup();
        let (mut low, mut high) = ((i64::MAX, i64::MAX), (i64::MIN, i64::MIN));
        for g in &at { low = (low.0.min(g.0), low.1.min(g.1)); high = (high.0.max(g.0), high.1.max(g.1)) }
        Ring { at, low, high, layers: vec![] }
    }
    fn layered(mut self) -> Ring {
        if self.at.len() < 32 { return self }
        self.layers = vec![vec![]; (self.at.len() / 4).min(4096)];
        for i in 0..self.at.len() - 1 { let (a, b) = (self.at[i].1, self.at[i + 1].1); for l in self.layer(a.min(b))..=self.layer(a.max(b)) { self.layers[l].push(i as u32) } }
        self
    }
    fn layer(&self, y: i64) -> usize { (i128::from((y - self.low.1).clamp(0, self.high.1 - self.low.1)) * (self.layers.len() as i128 - 1) / i128::from((self.high.1 - self.low.1).max(1))) as usize }
    /// Whether any segment that could be between two rows passes a test.
    fn any(&self, low: i64, high: i64, mut test: impl FnMut(G, G) -> bool) -> bool {
        if high < self.low.1 || low > self.high.1 { return false }
        if self.layers.is_empty() { return self.at.windows(2).any(|w| test(w[0], w[1])) }
        (self.layer(low)..=self.layer(high)).any(|l| self.layers[l].iter().any(|i| test(self.at[*i as usize], self.at[*i as usize + 1])))
    }
    /// Where a place is, for the outside or a hole of a polygon.
    fn side(&self, g: G) -> Side {
        if g.0 < self.low.0 || g.0 > self.high.0 || g.1 < self.low.1 || g.1 > self.high.1 { return Side::Out }
        let mut odd = false;
        let edge = self.any(g.1, g.1, |a, b| {
            if (a.1 > g.1) != (b.1 > g.1) { let t = turn(a, b, g); if t == 0 { return true } if (t > 0) == (b.1 > a.1) { odd = !odd } false } else { a.1 == g.1 && b.1 == g.1 && between(a, b, g) || a == g || b == g }
        });
        if edge { Side::Edge } else if odd { Side::In } else { Side::Out }
    }
}

#[derive(Clone, Debug)]
pub enum Part {
    Place(G), Line(Ring), Polygon(Vec<Ring>),
    Circle(Circle),
}
/// A shape that's ready to be compared with others.
#[derive(Clone, Debug, Default)]
pub struct Parts { pub all: Vec<Part> }

/// Where the middle of a segment is, or the square beside it: near enough to tell which side of a corner it passes.
fn middle(a: G, b: G) -> G { (a.0 + (b.0 - a.0) / 2, a.1 + (b.1 - a.1) / 2) }
fn moved(g: G, by: i64) -> G { (g.0 + by, g.1) }
/// Where a place is in a polygon. `closed`: the edge of a hole is part of the hole.
fn side(rings: &[Ring], g: G, closed: bool) -> Side {
    let s = rings[0].side(g);
    if s != Side::In { return s }
    for h in &rings[1..] { match h.side(g) { Side::In => return Side::Out, Side::Edge => return if closed { Side::Out } else { Side::Edge }, Side::Out => {} } }
    Side::In
}
/// Whether a segment has anything in common with a polygon.
fn enters(rings: &[Ring], a: G, b: G, closed: bool) -> bool {
    if side(rings, a, closed) != Side::Out || side(rings, b, closed) != Side::Out { return true }
    let (low, high) = (a.1.min(b.1), a.1.max(b.1));
    rings[0].any(low, high, |c, d| meet(a, b, c, d)) || rings[1..].iter().any(|h| h.any(low, high, |c, d| cross(a, b, c, d))) || rings.len() > 1 && side(rings, middle(a, b), true) != Side::Out
}
/// Whether a segment is in a polygon, or on its edge.
fn stays(rings: &[Ring], a: G, b: G) -> bool {
    if side(rings, a, true) == Side::Out || side(rings, b, true) == Side::Out { return false }
    let (low, high) = (a.1.min(b.1), a.1.max(b.1));
    if rings.iter().any(|r| r.any(low, high, |c, d| cross(a, b, c, d))) { return false }
    // Between two places on the edge, it may still go outside, unless it goes along it.
    if rings[0].any(low, high, |c, d| on(c, d, a) && on(c, d, b)) { return true }
    side(rings, middle(a, b), true) != Side::Out
}
/// The nearest place to a circle on a segment, as if the map were flat, is in it.
fn near(c: &Circle, a: G, b: G) -> bool {
    let at = |g: G| (g.0 as f64 * LON, g.1 as f64 * LAT);
    let has = |x: f64, y: f64| c.has(Point { lat: y, lon: x });
    let ((ax, ay), (bx, by)) = (at(a), at(b));
    if has(ax, ay) || has(bx, by) { return true }
    let (dx, dy) = (bx - ax, by - ay);
    let long = dx * dx + dy * dy;
    let middle = (a.0 + b.0) as f64 / 2.0 * LON;
    let x = c.at.lon + ((middle - c.at.lon) / 360.0).round() * 360.0;
    let t = ((x - ax) * dx + (c.at.lat - ay) * dy) / long;
    long > 0.0 && (0.0..=1.0).contains(&t) && has(ax + dx * t, ay + dy * t)
}

impl Part {
    fn bounds(&self) -> Option<(G, G)> { match self { Part::Place(g) => Some((*g, *g)), Part::Line(r) => Some((r.low, r.high)), Part::Polygon(r) => Some((r[0].low, r[0].high)), Part::Circle(_) => None } }
    fn moved(&self, by: i64) -> Part {
        let ring = |r: &Ring| Ring { at: r.at.iter().map(|g| moved(*g, by)).collect(), low: moved(r.low, by), high: moved(r.high, by), layers: r.layers.clone() };
        match self { Part::Place(g) => Part::Place(moved(*g, by)), Part::Line(r) => Part::Line(ring(r)), Part::Polygon(r) => Part::Polygon(r.iter().map(ring).collect()), Part::Circle(c) => Part::Circle(*c) }
    }
    fn segments(&self) -> Box<dyn Iterator<Item = (G, G)> + '_> {
        match self { Part::Line(r) => Box::new(r.at.windows(2).map(|w| (w[0], w[1]))), Part::Polygon(r) => Box::new(r.iter().flat_map(|r| r.at.windows(2).map(|w| (w[0], w[1])))), _ => Box::new(std::iter::empty()) }
    }
    /// The places to compare one part at with another, going around the world if need be.
    fn turns(&self, q: &Part) -> Vec<i64> {
        match (self.bounds(), q.bounds()) { (Some((al, ah)), Some((bl, bh))) => [0, AROUND, -AROUND].into_iter().filter(|by| al.0 + by <= bh.0 && ah.0 + by >= bl.0 && al.1 <= bh.1 && ah.1 >= bl.1).collect(), _ => vec![0] }
    }
    /// Whether this part of a record has anything in common with one of a query.
    fn touches(&self, q: &Part) -> bool { self.turns(q).into_iter().any(|by| if by == 0 { self.touches_here(q) } else { self.moved(by).touches_here(q) }) }
    fn touches_here(&self, q: &Part) -> bool {
        match (self, q) {
            (Part::Place(a), Part::Place(b)) => a == b,
            (Part::Place(g), Part::Line(r)) | (Part::Line(r), Part::Place(g)) => r.any(g.1, g.1, |a, b| on(a, b, *g)) || r.at.contains(g),
            (Part::Place(g), Part::Polygon(r)) => side(r, *g, true) != Side::Out,
            (Part::Polygon(r), Part::Place(g)) => side(r, *g, false) != Side::Out,
            (Part::Line(r), Part::Line(s)) => r.at.windows(2).any(|w| s.any(w[0].1.min(w[1].1), w[0].1.max(w[1].1), |c, d| meet(w[0], w[1], c, d))),
            (Part::Line(_), Part::Polygon(r)) => self.segments().any(|(a, b)| enters(r, a, b, true)),
            (Part::Polygon(r), Part::Line(_)) => q.segments().any(|(a, b)| enters(r, a, b, false)),
            (Part::Polygon(r), Part::Polygon(s)) => self.segments().any(|(a, b)| enters(s, a, b, true)) || side(r, s[0].at[0], false) != Side::Out,
            (Part::Place(g), Part::Circle(c)) => c.has(Point { lat: g.1 as f64 * LAT, lon: g.0 as f64 * LON }),
            (Part::Line(_), Part::Circle(c)) => self.segments().any(|(a, b)| near(c, a, b)),
            (Part::Polygon(r), Part::Circle(c)) => { let at = (col(c.at.lon), row(c.at.lat)); [0, AROUND].iter().any(|by| side(r, moved(at, *by), false) != Side::Out) || self.segments().any(|(a, b)| near(c, a, b)) }
            (Part::Circle(_), _) => false,
        }
    }
    /// Whether this part of a record is all in one of a query.
    fn is_in(&self, q: &Part) -> bool { self.turns(q).into_iter().any(|by| if by == 0 { self.is_in_here(q) } else { self.moved(by).is_in_here(q) }) }
    fn is_in_here(&self, q: &Part) -> bool {
        match (self, q) {
            (Part::Place(_), _) => self.touches_here(q),
            (Part::Line(_), Part::Polygon(r)) => self.segments().all(|(a, b)| stays(r, a, b)),
            (Part::Polygon(own), Part::Polygon(r)) => self.segments().all(|(a, b)| stays(r, a, b)) && !r[1..].iter().any(|h| h.at.iter().any(|g| side(own, *g, true) == Side::In)),
            (Part::Line(_) | Part::Polygon(_), Part::Circle(c)) => self.segments().all(|(a, _)| c.has(Point { lat: a.1 as f64 * LAT, lon: a.0 as f64 * LON })) && self.segments().last().is_some_and(|(_, b)| c.has(Point { lat: b.1 as f64 * LAT, lon: b.0 as f64 * LON })),
            _ => false,
        }
    }
    /// Whether this part of a record has all of one of a query, which may not even touch its edge if it's more than a place.
    fn has(&self, q: &Part) -> bool { self.turns(q).into_iter().any(|by| if by == 0 { self.has_here(q) } else { self.moved(by).has_here(q) }) }
    fn has_here(&self, q: &Part) -> bool {
        match (self, q) {
            (_, Part::Place(_)) => self.touches_here(q),
            (Part::Polygon(r), Part::Line(_) | Part::Polygon(_)) => {
                q.segments().all(|(a, b)| side(r, a, false) == Side::In && !r.iter().any(|r| r.any(a.1.min(b.1), a.1.max(b.1), |c, d| meet(a, b, c, d))))
                    && match q { Part::Polygon(s) => !r[1..].iter().any(|h| side(s, h.at[0], true) != Side::Out), _ => true }
            }
            (Part::Polygon(r), Part::Circle(c)) => { let at = (col(c.at.lon), row(c.at.lat)); [0, AROUND].iter().any(|by| side(r, moved(at, *by), false) == Side::In) && !self.segments().any(|(a, b)| near(c, a, b)) }
            _ => false,
        }
    }
}

/// How the shape of a record has to be to that of a query.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Relation { Intersects, Disjoint, Within, Contains }
impl Relation {
    pub fn named(s: &str) -> Option<Relation> { Some(match s.to_lowercase().as_str() { "intersects" => Relation::Intersects, "disjoint" => Relation::Disjoint, "within" => Relation::Within, "contains" => Relation::Contains, _ => return None }) }
}

/// The shape in a field of a record.
pub fn for_field(def: &crate::mapping::FieldDef, v: &Value) -> Res<Parts> {
    let crate::mapping::Type::Shape { clockwise, height, close } = def.ty else { unreachable!("only for shapes") };
    let wrong = |e: EsError| if e.reason.contains("Speir") { e } else { EsError::doc(format!("failed to parse field [{}] of type [geo_shape]: {}", def.path, e.reason)) };
    let shape = read(v, How { close, clockwise }).map_err(wrong)?;
    if !height && let Some(z) = shape.height() { return Err(wrong(bad(format!("Exception parsing coordinates: found Z value [{}] but [ignore_z_value] parameter is [false]", java_number(z))))) }
    if let Shape::Circle(..) = shape { return Err(wrong(bad("CIRCLE geometry is not supported"))) }
    let parts = Parts::of(&shape, clockwise).map_err(wrong)?;
    if parts.all.is_empty() { return Err(EsError::doc(format!("failed to parse field [{}] of type [geo_shape]: there is nothing in the shape", def.path))) }
    Ok(parts)
}

impl Parts {
    /// `clockwise` is how the outsides of polygons are written.
    pub fn of(shape: &Shape, clockwise: bool) -> Res<Parts> { let mut out = Parts::default(); out.add(shape, clockwise)?; Ok(out) }
    fn add(&mut self, shape: &Shape, clockwise: bool) -> Res<()> {
        let check = |l: &[P]| match l.iter().find(|q| q.y.abs() > 90.0 || q.y.is_nan() || q.x.is_nan() || q.x.abs() > 1e6) { Some(q) => Err(EsError::unsupported(format!("a shape that goes past a pole, as at ({} {})", q.x, q.y))), None => Ok(()) };
        match shape {
            Shape::Point(q) => {
                if q.x.is_nan() || q.y.is_nan() { return Err(bad(format!("invalid {} NaN; must be between -{:?} and {1:?}", if q.x.is_nan() { "longitude" } else { "latitude" }, if q.x.is_nan() { 180.0 } else { 90.0 }))) }
                let at = Point { lat: q.y, lon: q.x };
                let at = if at.valid() { at } else { at.around() };
                self.all.push(Part::Place((col(at.lon), row(at.lat))));
            }
            Shape::Points(l) => for q in l { self.add(&Shape::Point(*q), clockwise)? },
            Shape::Line(l) => {
                check(l)?;
                let shift = ((width(l).0 + 180.0) / 360.0).floor();
                let shift = if l.iter().all(|q| q.x.abs() <= 180.0) { 0.0 } else { shift * 360.0 };
                if width(l).1 - width(l).0 > 360.0 { return Err(EsError::unsupported("a line that's longer than the world is wide")) }
                let r = Ring::of(l.iter().map(|q| snap(&p(q.x - shift, q.y))));
                self.all.push(if r.at.len() == 1 { Part::Place(r.at[0]) } else { Part::Line(r) });
            }
            Shape::Lines(l) => for l in l { self.add(&Shape::Line(l.clone()), clockwise)? },
            Shape::Polygon(rings) => {
                for r in rings { check(r)? }
                let unrolled = unrolled(rings, clockwise)?;
                let mut grid: Vec<Ring> = unrolled.as_ref().unwrap_or(rings).iter().map(|r| Ring::of(r.iter().map(snap))).collect();
                valid(&grid)?;
                // The whole world has no edge on the left and the right.
                if grid.len() == 1 && grid[0].at.len() == 5 && (grid[0].low.0, grid[0].high.0) == (-AROUND / 2, AROUND / 2 - 1) && grid[0].at.iter().all(|g| [grid[0].low.0, grid[0].high.0].contains(&g.0) && [grid[0].low.1, grid[0].high.1].contains(&g.1)) {
                    grid = vec![Ring::of(grid[0].at.iter().map(|g| (if g.0 < 0 { g.0 - AROUND } else { g.0 + AROUND }, g.1)))];
                }
                self.all.push(Part::Polygon(grid.into_iter().map(Ring::layered).collect()));
            }
            Shape::Polygons(l) => for r in l { self.add(&Shape::Polygon(r.clone()), clockwise)? },
            Shape::All(l) => for s in l { self.add(s, clockwise)? },
            Shape::Box([left, top, right, bottom]) => {
                let (l, r) = (col(*left), if right < left { col(*right) + AROUND } else { col(*right) });
                self.rectangle(Square { low: (row(*bottom), l), high: (row(*top), r) });
            }
            Shape::Circle(q, radius) => {
                if radius.is_nan() || *radius < 0.0 { return Err(bad(format!("Circle radius [{}] cannot be negative", java_number(*radius)))) }
                let at = Point { lat: q.y, lon: q.x };
                if !at.valid() { return Err(bad(format!("invalid latitude or longitude ({} {})", q.x, q.y))) }
                self.all.push(Part::Circle(Circle::new(at, *radius)));
            }
        }
        Ok(())
    }
    /// All of these squares, the ones on the edges too.
    pub fn rectangle(&mut self, s: Square) {
        let ((bottom, mut l), (top, mut r)) = (s.low, s.high);
        if (l, r) == (-AROUND / 2, AROUND / 2 - 1) { (l, r) = (l - AROUND, r + AROUND) }
        self.all.push(if (l, bottom) == (r, top) { Part::Place((l, bottom)) } else if l == r || bottom == top { Part::Line(Ring::of([(l, bottom), (r, top)].into_iter())) } else { Part::Polygon(vec![Ring::of([(l, bottom), (r, bottom), (r, top), (l, top), (l, bottom)].into_iter())]) });
    }
    /// A polygon as if the map were flat, with nothing checked.
    pub fn flat(points: &[Point]) -> Parts { Parts { all: vec![Part::Polygon(vec![Ring::of(points.iter().map(|q| (col(q.lon), row(q.lat)))).layered()])] } }
    pub fn circle(c: Circle) -> Parts { Parts { all: vec![Part::Circle(c)] } }
    pub fn point(code: i64) -> Parts { Parts { all: vec![Part::Place((i64::from(code as i32), code >> 32))] } }
    pub fn has_lines(&self) -> bool { self.all.iter().any(|p| matches!(p, Part::Line(_))) }
    /// Whether a record with these shapes, together, is what a query asks for.
    pub fn relates(&self, q: &Parts, how: Relation) -> bool {
        if self.all.is_empty() || q.all.is_empty() { return false }
        let touches = || self.all.iter().any(|a| q.all.iter().any(|b| a.touches(b)));
        match how {
            Relation::Intersects => touches(),
            Relation::Disjoint => !touches(),
            Relation::Within => self.all.iter().all(|a| q.all.iter().any(|b| a.is_in(b))),
            Relation::Contains => q.all.iter().all(|b| self.all.iter().any(|a| a.has(b))),
        }
    }
    /// The rows and columns it has something in, with the columns between those of the map.
    pub fn square(&self) -> Option<Square> {
        let mut out: Option<Square> = None;
        for part in &self.all {
            let (low, high) = match part {
                Part::Circle(c) => { let (a, b) = c.rows(); ((-AROUND / 2, a), (AROUND / 2 - 1, b)) }
                part => { let (low, high) = part.bounds()?; if low.0 < -AROUND / 2 || high.0 >= AROUND / 2 { ((-AROUND / 2, low.1), (AROUND / 2 - 1, high.1)) } else { (low, high) } }
            };
            out = Some(match out { None => Square { low: (low.1, low.0), high: (high.1, high.0) }, Some(s) => Square { low: (s.low.0.min(low.1), s.low.1.min(low.0)), high: (s.high.0.max(high.1), s.high.1.max(high.0)) } });
        }
        out
    }
    /// The bounds of each part, cut at the date line.
    pub fn extents(&self) -> Vec<Square> {
        let mut out = vec![];
        for (low, high) in self.all.iter().filter_map(Part::bounds) {
            if high.0 < AROUND / 2 { out.push(Square { low: (low.1, low.0), high: (high.1, high.0) }); continue }
            out.push(Square { low: (low.1, low.0), high: (high.1, AROUND / 2 - 1) });
            out.push(Square { low: (low.1, -AROUND / 2), high: (high.1, high.0 - AROUND) });
        }
        out
    }

    /// As bytes, to be kept beside the record.
    pub fn bytes(&self) -> Vec<u8> {
        fn number(out: &mut Vec<u8>, mut n: u64) { while n > 127 { out.push(n as u8 | 128); n >>= 7 } out.push(n as u8) }
        let zigzag = |n: i64| ((n << 1) ^ (n >> 63)) as u64;
        let (mut out, mut last) = (vec![], (0, 0));
        number(&mut out, self.all.len() as u64);
        for part in &self.all {
            let (kind, rings): (u8, Vec<&[G]>) = match part { Part::Place(g) => (0, vec![std::slice::from_ref(g)]), Part::Line(r) => (1, vec![&r.at]), Part::Polygon(r) => (2, r.iter().map(|r| &r.at[..r.at.len() - 1]).collect()), Part::Circle(_) => continue };
            out.push(kind);
            if kind == 2 { number(&mut out, rings.len() as u64) }
            for r in rings {
                if kind > 0 { number(&mut out, r.len() as u64) }
                for g in r { number(&mut out, zigzag(g.0 - last.0)); number(&mut out, zigzag(g.1 - last.1)); last = *g }
            }
        }
        out
    }
    pub fn from_bytes(bytes: &[u8]) -> Option<Parts> {
        let mut at = bytes.iter();
        fn number(at: &mut std::slice::Iter<u8>) -> Option<u64> { let (mut n, mut shift) = (0u64, 0); loop { let b = *at.next()?; n |= u64::from(b & 127) << shift; if b < 128 { return Some(n) } shift += 7; if shift > 63 { return None } } }
        let mut last = (0i64, 0i64);
        let mut place = |at: &mut std::slice::Iter<u8>| -> Option<G> { let mut one = || number(at).map(|n| (n >> 1) as i64 ^ -((n & 1) as i64)); let (x, y) = (one()?, one()?); last = (last.0 + x, last.1 + y); Some(last) };
        let mut all = vec![];
        for _ in 0..number(&mut at)? {
            all.push(match at.next()? {
                0 => Part::Place(place(&mut at)?),
                1 => { let n = number(&mut at)?; Part::Line(Ring::of((0..n).map(|_| place(&mut at)).collect::<Option<Vec<_>>>()?.into_iter())) }
                _ => { let rings = number(&mut at)?; Part::Polygon((0..rings).map(|_| { let n = number(&mut at)?; let mut l = (0..n).map(|_| place(&mut at)).collect::<Option<Vec<_>>>()?; l.push(*l.first()?); Some(Ring::of(l.into_iter())) }).collect::<Option<_>>()?) }
            });
        }
        Some(Parts { all })
    }
}

/// Mistakes in a polygon that would make it unclear what's inside.
fn valid(rings: &[Ring]) -> Res<()> {
    let shown = |g: G| (java_number(g.0 as f64 * LON), java_number(g.1 as f64 * LAT));
    for (i, r) in rings.iter().enumerate() {
        let area: i128 = r.at.windows(2).map(|w| i128::from(w[0].0 - r.at[0].0) * i128::from(w[1].1 - r.at[0].1) - i128::from(w[1].0 - r.at[0].0) * i128::from(w[0].1 - r.at[0].1)).sum();
        let flat = r.at.len() < 4 || r.at.iter().all(|g| turn(r.at[0], r.at[1], *g) == 0);
        if flat || area == 0 && r.at.len() < 5 { return Err(bad(if i == 0 { "at least three non-collinear points required".into() } else { format!("Points are all coplanar in hole: {:?}", r.at.iter().map(|g| shown(*g)).collect::<Vec<_>>()) })) }
    }
    // Segments from left to right, so that only those near each other are compared.
    let mut all: Vec<(i64, i64, G, G)> = rings.iter().flat_map(|r| r.at.windows(2).map(|w| (w[0].0.min(w[1].0), w[0].0.max(w[1].0), w[0], w[1]))).collect();
    all.sort_unstable_by_key(|s| s.0);
    for (i, (_, right, a, b)) in all.iter().enumerate() {
        for (left, _, c, d) in &all[i + 1..] {
            if left > right { break }
            if cross(*a, *b, *c, *d) {
                let t = turn(*c, *d, *a) as f64 / (turn(*c, *d, *a) - turn(*c, *d, *b)) as f64;
                let (x, y) = (a.0 as f64 + t * (b.0 - a.0) as f64, a.1 as f64 + t * (b.1 - a.1) as f64);
                return Err(bad(format!("Polygon self-intersection at lat={} lon={}", java_number(y * LAT), java_number(x * LON))))
            }
        }
    }
    if let Some(h) = rings[1..].iter().find(|h| h.at.iter().any(|g| rings[0].side(*g) == Side::Out)) { return Err(bad(format!("Illegal hole detected: [{}]", h.at.iter().map(|g| { let (x, y) = shown(*g); format!("[{x}, {y}]") }).collect::<Vec<_>>().join(", ")))) }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parts(s: &str) -> Parts { Parts::of(&wkt(s).unwrap(), false).unwrap() }
    #[test]
    fn reading_and_writing() {
        for s in ["POINT (1.0 2.0)", "LINESTRING (0.0 0.0, 1.0 1.0)", "POLYGON ((0.0 0.0, 9.0 0.0, 9.0 9.0, 0.0 0.0), (5.0 1.0, 6.0 1.0, 6.0 2.0, 5.0 1.0))", "MULTIPOINT (1.0 2.0, 3.0 4.0 5.0)", "MULTILINESTRING ((0.0 0.0, 1.0 1.0),(2.0 2.0, 3.0 3.0))", "GEOMETRYCOLLECTION (POINT (1.0 1.0),BBOX (1.0, 5.0, 9.0, 2.0))"] {
            let shape = wkt(s).unwrap();
            assert_eq!(shape.text(), s);
            if !s.contains("BBOX") { assert_eq!(read(&shape.json(), How::default()).unwrap(), shape) }
        }
        for s in ["", "x", "POINT (1)", "POINT 1 2", "LINESTRING (1 1)", "POLYGON ((0 0, 1 0, 1 1))", "POLYGON EMPTY", "BBOX (1, 2, 1, 5)", "BBOX (1, 190, 5, 1)", "TRIANGLE ((0 0, 1 0, 1 1, 0 0))"] { assert!(wkt(s).is_err(), "{s}") }
    }
    #[test]
    fn across_the_date_line() {
        // As Elasticsearch shows them.
        for (s, want) in [
            ("POLYGON ((170 0, 185 -3, 190 0, 192 5, 190 10, 170 10, 170 0))", "MULTIPOLYGON (((180.0 -2.0, 180.0 10.0, 170.0 10.0, 170.0 0.0, 180.0 -2.0)),((-180.0 10.0, -180.0 -2.0, -175.0 -3.0, -170.0 0.0, -168.0 5.0, -170.0 10.0, -180.0 10.0)))"),
            ("POLYGON ((170 0, 190 0, 190 2, 175 5, 190 8, 190 10, 170 10, 170 0))", "MULTIPOLYGON (((180.0 0.0, 180.0 4.0, 175.0 5.0, 180.0 6.0, 180.0 10.0, 170.0 10.0, 170.0 0.0, 180.0 0.0)),((-180.0 4.0, -180.0 0.0, -170.0 0.0, -170.0 2.0, -180.0 4.0)),((-180.0 10.0, -180.0 6.0, -170.0 8.0, -170.0 10.0, -180.0 10.0)))"),
            ("POLYGON ((190 0, 190 10, 170 10, 170 8, 185 5, 170 2, 170 0, 190 0))", "MULTIPOLYGON (((180.0 0.0, 180.0 4.0, 170.0 2.0, 170.0 0.0, 180.0 0.0)),((-180.0 4.0, -180.0 0.0, -170.0 0.0, -170.0 10.0, -180.0 10.0, -180.0 6.0, -175.0 5.0, -180.0 4.0)),((180.0 6.0, 180.0 10.0, 170.0 10.0, 170.0 8.0, 180.0 6.0)))"),
            ("POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0), (178 4, 178 6, 182 6, 182 4, 178 4))", "MULTIPOLYGON (((180.0 0.0, 180.0 4.0, 178.0 4.0, 178.0 6.0, 180.0 6.0, 180.0 10.0, 170.0 10.0, 170.0 0.0, 180.0 0.0)),((-180.0 4.0, -180.0 0.0, -170.0 0.0, -170.0 10.0, -180.0 10.0, -180.0 6.0, -178.0 6.0, -178.0 4.0, -180.0 4.0)))"),
            ("POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0), (182 4, 182 6, 184 6, 184 4, 182 4))", "MULTIPOLYGON (((180.0 0.0, 180.0 10.0, 170.0 10.0, 170.0 0.0, 180.0 0.0)),((-180.0 10.0, -180.0 0.0, -170.0 0.0, -170.0 10.0, -180.0 10.0), (-178.0 6.0, -176.0 6.0, -176.0 4.0, -178.0 4.0, -178.0 6.0)))"),
            ("POLYGON ((170 0, 180 -5, 190 0, 190 10, 180 12, 170 10, 170 0))", "MULTIPOLYGON (((180.0 -5.0, 180.0 12.0, 170.0 10.0, 170.0 0.0, 180.0 -5.0)),((-180.0 12.0, -180.0 -5.0, -170.0 0.0, -170.0 10.0, -180.0 12.0)))"),
            ("POLYGON ((180 0, 190 0, 190 10, 180 10, 175 5, 180 0))", "MULTIPOLYGON (((180.0 0.0, 180.0 10.0, 175.0 5.0, 180.0 0.0)),((-180.0 10.0, -180.0 0.0, -170.0 0.0, -170.0 10.0, -180.0 10.0)))"),
            ("POLYGON ((-100 0, 100 0, 100 10, -100 10, -100 0))", "POLYGON ((100.0 0.0, 100.0 10.0, -100.0 10.0, -100.0 0.0, 100.0 0.0))"),
            ("POLYGON ((-100 0, -100 10, 100 10, 100 0, -100 0))", "MULTIPOLYGON (((180.0 0.0, 180.0 10.0, 100.0 10.0, 100.0 0.0, 180.0 0.0)),((-180.0 10.0, -180.0 0.0, -100.0 0.0, -100.0 10.0, -180.0 10.0)))"),
            ("POLYGON ((-180 0, 180 0, 180 10, -180 10, -180 0))", "POLYGON ((-180.0 0.0, 180.0 0.0, 180.0 10.0, -180.0 10.0, -180.0 0.0))"),
            ("MULTIPOLYGON (((0 1, 1 1, 1 0, 0 0, 0 1)), ((170 0, 190 0, 190 10, 170 10, 170 0)))", "MULTIPOLYGON (((0.0 0.0, 1.0 0.0, 1.0 1.0, 0.0 1.0, 0.0 0.0)),((180.0 0.0, 180.0 10.0, 170.0 10.0, 170.0 0.0, 180.0 0.0)),((-180.0 10.0, -180.0 0.0, -170.0 0.0, -170.0 10.0, -180.0 10.0)))"),
            ("LINESTRING (170 0, 190 0, 170 5, 190 10)", "MULTILINESTRING ((170.0 0.0, 180.0 0.0),(-180.0 0.0, -170.0 0.0, -180.0 2.5),(180.0 2.5, 170.0 5.0, 180.0 7.5),(-180.0 7.5, -170.0 10.0))"),
            ("LINESTRING (0 0, 540 10)", "MULTILINESTRING ((0.0 0.0, 180.0 3.333333333333333),(-180.0 3.333333333333333, 180.0 10.0))"),
            ("LINESTRING (170 0, 180 0, 180 5, 190 5)", "MULTILINESTRING ((170.0 0.0, 180.0 0.0),(-180.0 0.0, -180.0 5.0, -170.0 5.0))"),
            ("LINESTRING (-170 5, -180 0, -190 5)", "MULTILINESTRING ((-170.0 5.0, -180.0 0.0),(180.0 0.0, 170.0 5.0))"),
            ("LINESTRING (190 5, 180 0, 190 -5)", "LINESTRING (-170.0 5.0, -180.0 0.0, -170.0 -5.0)"),
            ("LINESTRING (180 0, 540 0)", "LINESTRING (-180.0 0.0, 180.0 0.0)"),
            ("LINESTRING (200 0, 170 0)", "MULTILINESTRING ((-160.0 0.0, -180.0 0.0),(180.0 0.0, 170.0 0.0))"),
            ("POINT (5 95)", "POINT (-175.0 85.0)"),
        ] { assert_eq!(wkt(s).unwrap().shown(false).unwrap().text(), want, "{s}") }
        assert_eq!(wkt("POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0))").unwrap().shown(true).unwrap().text(), "MULTIPOLYGON (((-180.0 0.0, -180.0 10.0, -170.0 10.0, -170.0 0.0, -180.0 0.0)),((180.0 10.0, 180.0 0.0, 170.0 0.0, 170.0 10.0, 180.0 10.0)))");
    }
    #[test]
    fn relations() {
        let square = "POLYGON ((0 0, 10 0, 10 10, 0 10, 0 0))";
        let ring = "POLYGON ((0 0, 20 0, 20 20, 0 20, 0 0), (5 5, 15 5, 15 15, 5 15, 5 5))";
        let is = |a: &str, b: &str| [Relation::Intersects, Relation::Disjoint, Relation::Within, Relation::Contains].map(|r| parts(a).relates(&parts(b), r));
        for (a, b, want) in [
            (square, "POLYGON ((10 0, 20 0, 20 10, 10 10, 10 0))", [true, false, false, false]),
            (square, "POLYGON ((-1 -1, 11 -1, 11 11, -1 11, -1 -1))", [true, false, true, false]),
            (square, "POLYGON ((1 1, 9 1, 9 9, 1 9, 1 1))", [true, false, false, true]),
            (square, square, [true, false, true, false]),
            (square, "POINT (10 5)", [true, false, false, true]),
            (square, "LINESTRING (2 2, 8 8)", [true, false, false, true]),
            (square, "LINESTRING (0 0, 8 8)", [true, false, false, false]),
            ("LINESTRING (0 5, 10 5)", "POINT (5 5)", [true, false, false, true]),
            ("POLYGON ((6 6, 7 6, 7 7, 6 7, 6 6))", ring, [false, true, false, false]),
            ("POINT (5 7)", ring, [false, true, false, false]),
            (ring, "POINT (5 7)", [true, false, false, true]),
            (ring, "POLYGON ((1 1, 19 1, 19 19, 1 19, 1 1))", [true, false, false, false]),
            ("POLYGON ((1 1, 19 1, 19 19, 1 19, 1 1))", ring, [true, false, false, false]),
            ("LINESTRING (6 6, 14 14)", ring, [false, true, false, false]),
            ("LINESTRING (6 6, 16 16)", ring, [true, false, false, false]),
            ("POINT (-175 5)", "POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0))", [true, false, true, false]),
            ("POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0))", "POINT (-175 5)", [true, false, false, true]),
            ("POLYGON ((170 0, 190 0, 190 10, 170 10, 170 0))", "BBOX (-180, 180, 90, -90)", [true, false, true, false]),
            ("POINT (180 5)", "BBOX (-180, -170, 10, 0)", [false, true, false, false]),
            ("GEOMETRYCOLLECTION (POINT (5 5), POINT (50 50))", square, [true, false, false, false]),
            ("POINT (5 5)", "GEOMETRYCOLLECTION (POINT (5 5), POINT (50 50))", [true, false, true, false]),
        ] {
            assert_eq!(is(a, b), want, "{a} {b}");
            // And after having been written to the index.
            let kept = Parts::from_bytes(&parts(a).bytes()).unwrap();
            assert_eq!(kept.relates(&parts(b), Relation::Intersects), want[0]);
        }
        let near = Parts::of(&Shape::Circle(p(5.0, 11.0), 120_000.0), false).unwrap();
        assert!(parts(square).relates(&near, Relation::Intersects) && !parts(square).relates(&near, Relation::Contains));
        for s in ["POLYGON ((0 0, 4 4, 4 0, 0 4, 0 0))", "POLYGON ((0 0, 10 0, 20 0, 0 0))", "POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0), (5 5, 6 5, 6 6, 5 6, 5 5))"] { assert!(Parts::of(&wkt(s).unwrap(), false).is_err(), "{s}") }
        // Long ones are looked through in layers.
        let round: Vec<P> = (0..=400).map(|i| { let a = f64::from(i % 400) / 400.0 * std::f64::consts::TAU; p(a.cos() * 10.0, a.sin() * 10.0) }).collect();
        let round = Parts::of(&Shape::Polygon(vec![round]), false).unwrap();
        for i in 0..200 { let (x, y) = (f64::from(i % 20) - 10.0, f64::from(i / 10) - 10.0); let far = x.hypot(y); if (far - 10.0).abs() > 0.1 { assert_eq!(Parts::of(&Shape::Point(p(x, y)), false).unwrap().relates(&round, Relation::Within), far < 10.0, "{x} {y}") } }
    }
}
