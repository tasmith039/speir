//! Queries on `geo_point` and `geo_shape` fields, `distance_feature`, and those on fields that hold ranges. Each becomes a
//! query that quickly finds every record that might match, and something that looks at its values.
use crate::error::{EsError, Res};
use crate::geo::{self, Bounds, Circle, Point, Square, Strict};
use crate::look::{Look, Scan, See};
use crate::mapping::{FieldDef, Type};
use crate::query::{Ctx, Opts, Q, all, any, boost, cant, field_body, none, text};
use crate::ranges::{self, Span, Spanning};
use crate::runtime::Is;
use crate::shapes::{self, How, Parts, Relation};
use serde_json::Value;
use std::fmt;
use std::ops::Bound;
use std::sync::Arc;
use tantivy::columnar::{BytesColumn, Column};
use tantivy::query::{BooleanQuery, Occur, RangeQuery};
use tantivy::{DocId, SegmentReader, Term};

/// The queries that are in this file.
pub const PLACES: [&str; 6] = ["geo_distance", "geo_bounding_box", "geo_polygon", "geo_shape", "geo_grid", "distance_feature"];

/// What a query on places comes to.
pub struct Found { pub field: Arc<FieldDef>, pub candidates: Q, pub look: Arc<dyn Look>, pub score: f32 }
impl Found { pub fn query(self) -> Q { if self.field.made.is_some() { return crate::query::boosted(self.candidates, self.score) } crate::query::boosted(Box::new(Scan { candidates: self.candidates.into(), look: self.look }), self.score) } }

/// Looks at each value of a field that holds whole numbers, points and dates among them. The best score counts.
#[derive(Clone)]
pub struct Each { slot: String, what: String, score: Arc<dyn Fn(i64) -> Option<f64> + Send + Sync> }
impl fmt::Debug for Each { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, "{} in {}", self.what, self.slot) } }
struct SeeEach { column: Column<i64>, score: Arc<dyn Fn(i64) -> Option<f64> + Send + Sync> }
impl Look for Each { fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> { Ok(r.fast_fields().column_opt(&self.slot)?.map(|column| Box::new(SeeEach { column, score: self.score.clone() }) as Box<dyn See>)) } }
impl See for SeeEach {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        self.column.values_for_doc(doc).enumerate().filter_map(|(i, v)| (self.score)(v).filter(|_| mine(i))).reduce(f64::max)
    }
}

/// Looks at all the shapes of a field together, or at all its points.
#[derive(Clone, Debug)]
struct Relating { slot: String, sides: Vec<String>, parts: Arc<Parts>, how: Relation }
enum SeeAll { Points(Column<i64>), Shapes(BytesColumn, [Column<i64>; 2]) }
struct SeeParts { values: SeeAll, parts: Arc<Parts>, how: Relation, near: Vec<Square> }
impl Look for Relating {
    fn open(&self, r: &SegmentReader) -> tantivy::Result<Option<Box<dyn See>>> {
        let fast = r.fast_fields();
        let values = match &self.sides[..] {
            [low, high] => match (fast.bytes(&self.slot)?, fast.column_opt(low)?, fast.column_opt(high)?) { (Some(b), Some(l), Some(h)) => SeeAll::Shapes(b, [l, h]), _ => return Ok(None) },
            _ => match fast.column_opt(&self.slot)? { Some(c) => SeeAll::Points(c), None => return Ok(None) },
        };
        Ok(Some(Box::new(SeeParts { values, parts: self.parts.clone(), how: self.how, near: near(&self.parts) })))
    }
}
/// The squares outside of which nothing can touch these.
fn near(q: &Parts) -> Vec<Square> { let mut out = q.extents(); if q.all.iter().any(|p| matches!(p, shapes::Part::Circle(_))) { out.extend(q.square()) } out }
impl See for SeeParts {
    fn see(&self, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Option<f64> {
        let mut found = Parts::default();
        match &self.values {
            SeeAll::Points(c) => for (i, code) in c.values_for_doc(doc).enumerate() { if mine(i) { found.all.extend(Parts::point(code).all) } },
            SeeAll::Shapes(bytes, [low, high]) => {
                let boxes = low.values_for_doc(doc).zip(high.values_for_doc(doc)).enumerate().filter(|(i, _)| mine(*i));
                let mut some = false;
                // Reading the shapes takes longer than comparing the boxes around them.
                let apart = !{ boxes }.any(|(_, (l, h))| { some = true; self.near.iter().any(|s| (l >> 32) <= s.high.0 && (h >> 32) >= s.low.0 && i64::from(l as i32) <= s.high.1 && i64::from(h as i32) >= s.low.1) });
                if !some { return None }
                if apart { return (self.how == Relation::Disjoint).then_some(1.0) }
                found = read(bytes, doc, mine);
            }
        }
        found.relates(&self.parts, self.how).then_some(1.0)
    }
}
/// The longest piece that a shape is kept in, as Tantivy has a limit. The first byte of each says whether it's the start.
pub const PIECE: usize = 60_000;
/// A record's shapes, together.
pub fn read(bytes: &BytesColumn, doc: DocId, mine: &dyn Fn(usize) -> bool) -> Parts {
    let (mut found, mut one, mut piece) = (Parts::default(), vec![], vec![]);
    let mut done = |one: &mut Vec<u8>| { if let Some(p) = Parts::from_bytes(one) { found.all.extend(p.all) } one.clear() };
    for (_, ord) in bytes.ords().values_for_doc(doc).enumerate().filter(|(i, _)| mine(*i)) {
        piece.clear();
        if !bytes.ord_to_bytes(ord, &mut piece).unwrap_or(false) { continue }
        if piece.first() == Some(&1) && !one.is_empty() { done(&mut one) }
        one.extend_from_slice(&piece[1..]);
    }
    if !one.is_empty() { done(&mut one) }
    found
}

fn unfit(why: impl Into<String>) -> EsError { EsError::new(400, "query_shard_exception", why) }
fn flag(o: &Opts, k: &str) -> Res<bool> { match o.get(k) { None | Some(Value::Null) => Ok(false), Some(Value::Bool(b)) => Ok(*b), Some(Value::String(s)) if s == "true" || s == "false" => Ok(s == "true"), Some(v) => Err(EsError::bad(format!("Failed to parse value [{v}] as only [true] or [false] are allowed."))) } }

impl Ctx<'_> {
    /// One of `PLACES`. `None` when the field isn't there, which finds nothing.
    pub fn place(&self, name: &str, body: &Value) -> Res<Option<Found>> {
        let o = crate::query::object(body, name)?;
        match name { "geo_distance" => self.geo_distance(o), "geo_bounding_box" => self.geo_bounding_box(o), "geo_polygon" => self.geo_polygon(o), "geo_shape" => self.geo_shape(o), "geo_grid" => self.geo_grid(o), _ => self.distance_feature(o) }
    }

    fn geo_field(&self, name: &str, query: &str, o: &Opts) -> Res<Option<Arc<FieldDef>>> {
        let ignore = flag(o, "ignore_unmapped")?;
        if self.mapping.field(name).is_none() { return if ignore { Ok(None) } else { Err(unfit(if query == "geo_shape" { format!("failed to find type for field [{name}]") } else { format!("failed to find geo field [{name}]") })) } }
        let Some(f) = self.lookup(name, query)? else { return Ok(None) };
        match f.ty {
            Type::Point { .. } => Ok(Some(f)),
            Type::Shape { .. } if query != "geo_polygon" => Ok(Some(f)),
            _ if query == "geo_polygon" => Err(unfit(format!("field [{name}] is not a geo_point field"))),
            _ => Err(unfit(format!("Field [{name}] is of unsupported type [{}] for [{query}] query", f.type_name()))),
        }
    }
    /// The one field that a query names, besides its options.
    fn only_field<'o>(&self, o: &'o Opts, query: &str, options: &[&str]) -> Res<(&'o str, &'o Value)> {
        let mut fields = o.iter().filter(|(k, _)| !options.contains(&k.as_str()) && !["boost", "_name", "ignore_unmapped"].contains(&k.as_str()));
        let (name, v) = fields.next().ok_or_else(|| EsError::bad("fieldName must not be null or empty"))?;
        if let Some((k, v2)) = fields.next() { return Err(EsError::parse(if v2.is_object() || v2.is_array() { format!("[{query}] query doesn't support multiple fields, found [{name}] and [{k}]") } else { format!("failed to parse [{query}] query. unexpected field [{k}]") })) }
        Ok((name, v))
    }

    /// Records that have a value in these rows of the map.
    fn in_rows(&self, f: &FieldDef, bands: &[(i64, i64)]) -> Res<Q> {
        let slot = self.slot(f)?;
        let least = |field, row: i64| Bound::Included(Term::from_field_i64(field, row << 32));
        let most = |field, row: i64| Bound::Included(Term::from_field_i64(field, row << 32 | 0xffff_ffff));
        let mut qs: Vec<Q> = vec![];
        for (low, high) in bands {
            qs.push(match &f.sides[..] {
                [a, b] => {
                    let (a, b) = (self.searcher.schema().get_field(a)?, self.searcher.schema().get_field(b)?);
                    Box::new(BooleanQuery::new(vec![(Occur::Must, Box::new(RangeQuery::new(Bound::Unbounded, most(a, *high)))), (Occur::Must, Box::new(RangeQuery::new(least(b, *low), Bound::Unbounded)))]))
                }
                _ => Box::new(RangeQuery::new(least(slot, *low), most(slot, *high))),
            });
        }
        Ok(any(qs))
    }
    /// A query for what's in, or crosses, some part of the map.
    fn related(&self, f: Arc<FieldDef>, parts: Parts, how: Relation, score: f32) -> Res<Found> {
        if f.made.is_some() { return self.made_there(f, Is::Together(Arc::new(move |codes| { let mut found = Parts::default(); for c in codes { found.all.extend(Parts::point(*c).all) } found.relates(&parts, how) }), "shape".into()), score) }
        self.slot(&f)?;
        let squares = near(&parts);
        let candidates = if self.outside(&f) || parts.all.is_empty() { none() } else if how == Relation::Disjoint { if self.nested.is_some() { all() } else { self.exists(&f.path)? } } else { self.in_rows(&f, &squares.iter().map(|s| (s.low.0, s.high.0)).collect::<Vec<_>>())? };
        let look = Arc::new(Relating { slot: f.slot()?.into(), sides: f.sides.clone(), parts: Arc::new(parts), how });
        Ok(Found { field: f, candidates, look, score })
    }
    /// The same for a runtime field, whose points are asked for with each record.
    fn made_there(&self, f: Arc<FieldDef>, is: Is, score: f32) -> Res<Found> { let candidates = self.asking(&f, is)?; let look = Arc::new(Each { slot: String::new(), what: String::new(), score: Arc::new(|_| None) }); Ok(Found { field: f, candidates, look, score }) }
    /// The same for points, with a quicker test.
    fn points(&self, f: Arc<FieldDef>, what: &str, rows: (i64, i64), is: impl Fn(i64) -> bool + Send + Sync + 'static, score: f32) -> Res<Found> {
        if f.made.is_some() { return self.made_there(f, Is::Together(Arc::new(move |codes| codes.iter().any(|c| is(*c))), what.into()), score) }
        self.slot(&f)?;
        let candidates = if self.outside(&f) { none() } else { self.in_rows(&f, &[rows])? };
        let look = Arc::new(Each { slot: f.slot()?.into(), what: what.into(), score: Arc::new(move |v| is(v).then_some(1.0)) });
        Ok(Found { field: f, candidates, look, score })
    }

    fn geo_distance(&self, o: &Opts) -> Res<Option<Found>> {
        const OPTIONS: [&str; 4] = ["distance", "unit", "distance_type", "validation_method"];
        let unit = o.get("unit").map_or(Ok(1.0), |u| geo::unit(u.as_str().unwrap_or_default()))?;
        let far = match o.get("distance") { None | Some(Value::Null) => return Err(EsError::parse("geo_distance requires 'distance' to be specified")), Some(d) => geo::length(d, unit)? };
        // How far a point is always goes along the sphere, whatever is asked for.
        if let Some(t) = o.get("distance_type").filter(|t| !t.is_null()) { let t = t.as_str().unwrap_or_default(); if !["arc", "plane"].iter().any(|k| k.eq_ignore_ascii_case(t)) { return Err(EsError::bad(format!("No geo distance for [{t}]"))) } }
        let strict = Strict::parse(o)?;
        if !(far > 0.0) { return Err(EsError::bad("distance must be greater than zero")) }
        // "at.lat" and "at.lon" may stand beside each other.
        let halves: Vec<(&str, &str, &Value)> = o.iter().filter_map(|(k, v)| { let (f, part) = k.rsplit_once('.')?; (["lat", "lon", "geohash"].contains(&part) && !v.is_object()).then_some((f, part, v)) }).collect();
        let number = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(geo::java_double)).ok_or_else(|| EsError::parse(format!("a coordinate must be a number, not {v}")));
        let (name, at) = match &halves[..] {
            [(f, "geohash", v)] => (*f, geo::point(v, true)?),
            [(f, a, v), (g, b, w)] if f == g && *a == "lat" && *b == "lon" => (*f, Point { lat: number(v)?, lon: number(w)? }),
            [(f, a, v), (g, b, w)] if f == g && *a == "lon" && *b == "lat" => (*f, Point { lat: number(w)?, lon: number(v)? }),
            _ => {
                let (name, v) = self.only_field(o, "geo_distance", &OPTIONS)?;
                let part = |p: &Value, k: &str| p.get(k).map_or(Ok(f64::NAN), number);
                (name, match v {
                    Value::Object(p) => { if p.keys().any(|k| !["lat", "lon", "geohash"].contains(&k.as_str())) { return Err(EsError::parse(format!("[geo_distance] query does not support [{name}]"))) } if let Some(h) = p.get("geohash") { geo::point(h, true)? } else { Point { lat: part(v, "lat")?, lon: part(v, "lon")? } } }
                    Value::Null => return Err(EsError::bad("fieldName must not be null or empty")),
                    v => geo::point(v, true)?,
                })
            }
        };
        let score = boost(o)?;
        let Some(f) = self.geo_field(name, "geo_distance", o)? else { return Ok(None) };
        if strict == Strict::Yes && !at.valid() { return Err(unfit("couldn't validate latitude/ longitude values")) }
        let at = if strict == Strict::Coerce { at.around() } else { at };
        if !at.valid() { return Ok(None) }
        let circle = Circle::new(at, far);
        if let Type::Shape { .. } = f.ty { return self.related(f, Parts::circle(circle), Relation::Intersects, score).map(Some) }
        self.points(f, "distance", circle.rows(), move |v| circle.has(Point::of(v)), score).map(Some)
    }

    fn geo_bounding_box(&self, o: &Opts) -> Res<Option<Found>> {
        let (name, v) = self.only_field(o, "geo_bounding_box", &["validation_method"])?;
        let mut b = Bounds::parse(v).map_err(|e| EsError::new(400, "parse_exception", format!("failed to parse [geo_bounding_box] query. [{}]", e.reason)))?;
        let strict = Strict::parse(o)?;
        for (side, v) in [("top latitude", b.top), ("bottom latitude", b.bottom), ("left longitude", b.left), ("right longitude", b.right)] { if !v.is_finite() { return Err(EsError::bad(format!("{side} is invalid: {}", crate::numbers::java_number(v)))) } }
        if b.top < b.bottom { return Err(EsError::bad(format!("top is below bottom corner: {} vs. {}", crate::numbers::java_number(b.top), crate::numbers::java_number(b.bottom)))) }
        let score = boost(o)?;
        let Some(f) = self.geo_field(name, "geo_bounding_box", o)? else { return Ok(None) };
        let [a, c] = b.corners();
        if strict == Strict::Yes && !(a.valid() && c.valid()) { return Err(unfit("couldn't validate latitude/ longitude values")) }
        if strict == Strict::Coerce {
            let whole = b.right > b.left && (b.right - b.left) % 360.0 == 0.0;
            // Latitudes past a pole turn the longitudes around, but not when they already go all the way.
            let (a, c) = if whole { (Point { lon: 0.0, ..a }.around(), Point { lon: 0.0, ..c }.around()) } else { (a.around(), c.around()) };
            b = Bounds { top: a.lat, left: if whole { -180.0 } else { a.lon }, bottom: c.lat, right: if whole { 180.0 } else { c.lon } };
        }
        for (what, v, most) in [("latitude", b.top, 90.0), ("latitude", b.bottom, 90.0), ("longitude", b.left, 180.0), ("longitude", b.right, 180.0)] { if v.abs() > most { return Err(unfit(format!("Exception creating query on Field [{name}] invalid {what} {}; must be between -{most:?} and {most:?}", crate::numbers::java_number(v)))) } }
        self.boxed(f, Square { low: (geo::row(b.bottom), geo::col(b.left)), high: (geo::row(b.top), geo::col(b.right)) }, score).map(Some)
    }
    /// Everything in a square of the map, which may cross the date line.
    fn boxed(&self, f: Arc<FieldDef>, s: Square, score: f32) -> Res<Found> {
        if let Type::Shape { .. } = f.ty {
            let mut parts = Parts::default();
            parts.rectangle(if s.low.1 > s.high.1 { Square { high: (s.high.0, s.high.1 + (1 << 32)), ..s } } else { s });
            return self.related(f, parts, Relation::Intersects, score);
        }
        let ((bottom, left), (top, right)) = (s.low, s.high);
        self.points(f, "box", (bottom, top), move |v| { let (row, col) = (v >> 32, i64::from(v as i32)); row >= bottom && row <= top && if left > right { col >= left || col <= right } else { col >= left && col <= right } }, score)
    }

    fn geo_polygon(&self, o: &Opts) -> Res<Option<Found>> {
        let (name, v) = self.only_field(o, "geo_polygon", &["validation_method"])?;
        let strict = Strict::parse(o)?;
        let p = v.as_object().ok_or_else(|| EsError::parse(format!("[geo_polygon] query needs [points] for [{name}]")))?;
        if let Some(k) = p.keys().find(|k| *k != "points") { return Err(EsError::parse(format!("[geo_polygon] query does not support [{k}]"))) }
        let mut points = p.get("points").and_then(Value::as_array).ok_or_else(|| EsError::parse("[geo_polygon] query needs a list of [points]"))?.iter().map(|v| geo::point(v, true)).collect::<Res<Vec<_>>>()?;
        if points.is_empty() { return Err(EsError::bad("polygon must not be null or empty")) }
        if points.first() != points.last() { points.push(points[0]) }
        if points.len() < 4 { return Err(EsError::bad("too few points defined for geo_polygon query")) }
        let score = boost(o)?;
        let Some(f) = self.geo_field(name, "geo_polygon", o)? else { return Ok(None) };
        if strict == Strict::Yes && points.iter().any(|p| !p.valid()) { return Err(unfit("couldn't validate latitude/ longitude values")) }
        if strict == Strict::Coerce { for p in &mut points { *p = p.around() } }
        if points.iter().any(|p| !p.valid()) { return Err(EsError::unsupported("points that aren't on the map in [geo_polygon]")) }
        self.related(f, Parts::flat(&points), Relation::Intersects, score).map(Some)
    }

    fn geo_grid(&self, o: &Opts) -> Res<Option<Found>> {
        let (name, v) = self.only_field(o, "geo_grid", &[])?;
        let p = v.as_object().filter(|p| p.len() == 1).ok_or_else(|| EsError::parse("[geo_grid] query needs exactly one of [geohash] and [geotile]"))?;
        let (kind, cell) = p.iter().next().expect("there's one");
        let cell = text(cell, "geo_grid")?;
        let score = boost(o)?;
        let field = || self.geo_field(name, "geo_grid", o);
        match kind.as_str() {
            "geotile" => {
                let (zoom, x, y) = geo::tile_name(&cell)?;
                let Some(f) = field()? else { return Ok(None) };
                // (What's further up or down than a map of tiles goes is in the outer ones when they're counted, but not here.)
                let mut s = geo::tile_square(x, y, zoom);
                (s.low.0, s.high.0) = (s.low.0.max(geo::row(-geo::LAST_TILE)), s.high.0.min(geo::row(geo::LAST_TILE)));
                self.boxed(f, s, score).map(Some)
            }
            "geohash" => { let s = geo::hash_square(&cell)?; let Some(f) = field()? else { return Ok(None) }; self.boxed(f, s, score).map(Some) }
            "geohex" => Err(EsError::unsupported("[geohex] in [geo_grid]")),
            k => Err(EsError::parse(format!("Invalid grid name [{k}]"))),
        }
    }

    fn geo_shape(&self, o: &Opts) -> Res<Option<Found>> {
        let (name, v) = self.only_field(o, "geo_shape", &[])?;
        let p = v.as_object().ok_or_else(|| EsError::parse(format!("[geo_shape] query needs a [shape] for [{name}]")))?;
        if let Some(k) = p.keys().find(|k| !["shape", "relation", "strategy", "indexed_shape"].contains(&k.as_str())) { return Err(EsError::parse(format!("[geo_shape] query does not support [{k}]"))) }
        let how = match p.get("relation") { None => Relation::Intersects, Some(r) => { let r = text(r, "geo_shape")?; Relation::named(&r).ok_or_else(|| EsError::parse(format!("Unknown shape operation [{r} ]")))? } };
        if p.contains_key("indexed_shape") { return Err(EsError::unsupported("[indexed_shape] in [geo_shape]")) }
        if let Some(s) = p.get("strategy") && s != "recursive" { return Err(EsError::unsupported(format!("[strategy: {s}] in [geo_shape]"))) }
        let shape = p.get("shape").filter(|s| !s.is_null()).ok_or_else(|| EsError::bad("either shape or indexedShapeId is required"))?;
        let empty = shape.as_str().is_some_and(|s| s.trim_end().to_uppercase().ends_with("EMPTY"));
        let shape = if empty { shapes::Shape::Points(vec![]) } else { shapes::read(shape, How { close: true, clockwise: false })? };
        // Without a [boost] of its own, it's only a filter.
        let score = if o.contains_key("boost") { boost(o)? } else { 0.0 };
        let Some(f) = self.geo_field(name, "geo_shape", o)? else { return Ok(None) };
        let mut parts = Parts::of(&shape, false).map_err(|e| if e.reason.contains("Speir") { e } else { cant(e.reason) })?;
        if how == Relation::Within && parts.has_lines() { return Err(unfit(format!("Exception creating query on Field [{name}] found an unsupported shape Line"))) }
        if let Type::Point { .. } = f.ty && how != Relation::Contains {
            parts.all.retain(|p| !matches!(p, shapes::Part::Line(_)));
            // No point is on a line there, so all of them are apart from it.
            if parts.all.is_empty() && !empty && how == Relation::Disjoint { return self.points(f, "anywhere", (i64::from(i32::MIN), i64::from(i32::MAX)), |_| true, score).map(Some) }
        }
        self.related(f, parts, how, score).map(Some)
    }

    /// Scores what's near an origin, or recent, the highest.
    fn distance_feature(&self, o: &Opts) -> Res<Option<Found>> {
        if let Some(k) = o.keys().find(|k| !["field", "origin", "pivot", "boost", "_name"].contains(&k.as_str())) { return Err(EsError::parse(format!("[distance_feature] unknown field [{k}]"))) }
        let need = |k: &str| o.get(k).filter(|v| !v.is_null()).ok_or_else(|| EsError::bad(format!("Required [{k}]")));
        if let Some(v) = o.get("pivot").filter(|v| !v.is_string()) { return Err(EsError::new(400, "x_content_parse_exception", format!("[distance_feature] pivot doesn't support values of type: {}", crate::error::token(v)))) }
        let (name, origin, pivot, score) = (text(need("field")?, "distance_feature")?, need("origin")?, need("pivot")?, boost(o)?);
        let Some(f) = self.lookup(&name, "distance_feature")? else { return Ok(None) };
        let slot: String = if f.made.is_some() { String::new() } else { f.slot()?.into() };
        let candidates = if f.made.is_some() || self.outside(&f) { none() } else if self.nested.is_some() { all() } else { self.exists(&f.path)? };
        let near = |far: f64, pivot: f64| pivot / (pivot + far);
        let how: Arc<dyn Fn(i64) -> Option<f64> + Send + Sync> = if let Type::Point { .. } = f.ty {
            let at = geo::point(origin, true)?;
            let pivot = geo::length(pivot, 1.0)?;
            if !(pivot > 0.0) { return Err(cant(format!("pivotDistance must be > 0, got {}", crate::numbers::java_number(pivot)))) }
            if !at.valid() { return Err(cant(at.off_the_map(""))) }
            Arc::new(move |v| Some(near(geo::distance(at, Point::of(v)), pivot)))
        } else if let Some((formats, nanos)) = f.date() {
            // A day stands for its end here.
            let at = self.instant(formats, nanos, origin, true, false, None)?;
            let ms = crate::score::duration(&text(pivot, "distance_feature")?).ok_or_else(|| EsError::parse(format!("failed to parse setting [distance_feature.pivot] with value [{}] as a time value: unit is missing or unrecognized", text(pivot, "distance_feature").unwrap_or_default())))?;
            let pivot = ms * if nanos { 1e6 } else { 1.0 };
            if !(pivot > 0.0) { return Err(cant(format!("pivotDistance must be > 0, got {}", pivot as i64))) }
            Arc::new(move |v| Some(near((v as f64 - at as f64).abs(), pivot)))
        } else {
            return Err(cant(format!("Illegal data type of [{}]![distance_feature] query can only be run on a date, date_nanos or geo_point field type!", f.type_name())))
        };
        if f.made.is_some() { return self.made_there(f, Is::Good(how, "nearness".into()), score).map(Some) }
        Ok(Some(Found { field: f, candidates, look: Arc::new(Each { slot, what: "nearness".into(), score: how }), score }))
    }

    /// Records with a range that has this to do with the one in a query. `None` when that has nothing in it.
    pub fn ranging(&self, f: &FieldDef, o: &Opts, how: ranges::Relation) -> Res<Option<Found>> {
        let Type::Range(span) = &f.ty else { unreachable!("only for ranges") };
        if !f.indexed { return Err(cant(format!("Cannot search on field [{}] since it is not indexed.", f.path))) }
        if o.contains_key("gt") && o.contains_key("gte") || o.contains_key("lt") && o.contains_key("lte") { return Err(EsError::parse("[range] can't have both [gt] and [gte], or both [lt] and [lte]")) }
        let formats = match (span, o.get("format")) { (Span::Date(_), Some(s)) => crate::dates::plain(crate::dates::parse_formats(s.as_str())?), (Span::Date(own), None) => own.clone(), (_, Some(_)) => return Err(EsError::parse("[format] only works on date fields")), _ => vec![] };
        let zone = o.get("time_zone").filter(|z| !z.is_null()).map(|z| z.as_str().and_then(crate::zones::Zone::named).ok_or_else(|| EsError::bad(format!("Unknown time-zone ID: {z}")))).transpose()?;
        let end = |k: &str, up: bool| -> Res<Option<ranges::End>> {
            let Some(v) = o.get(k).filter(|v| !v.is_null()) else { return Ok(None) };
            Ok(Some(if let Span::Date(_) = span { Span::instant(self.instant(&formats, false, v, up, o.contains_key("format"), zone.as_deref())?) } else { span.asked(v)? }))
        };
        let (low, over) = match end("gte", false)? { Some(e) => (Some(e), false), None => (end("gt", true)?, o.get("gt").is_some_and(|v| !v.is_null())) };
        let (high, under) = match end("lte", true)? { Some(e) => (Some(e), false), None => (end("lt", false)?, o.get("lt").is_some_and(|v| !v.is_null())) };
        let look = |wanted| Arc::new(Spanning { low: f.slot.clone().unwrap_or_default(), high: f.sides[0].clone(), words: *span == Span::Ip, wanted });
        if low.is_none() && high.is_none() {
            let candidates = if self.outside(f) { none() } else if self.nested.is_some() { all() } else { self.exists(&f.path)? };
            return Ok(Some(Found { field: Arc::new(f.clone()), candidates, look: look(ranges::Wanted { low: span.all(), high: span.all() }), score: 1.0 }));
        }
        let Some(wanted) = span.wanted(low, high, (over, under), how)? else { return Ok(None) };
        let (a, b) = (self.slot(f)?, self.searcher.schema().get_field(&f.sides[0])?);
        let every = span.all();
        let side = |field, (from, to): (ranges::End, ranges::End)| -> Q {
            let term = |e| match span.typed(e) { crate::mapping::Typed::Int(n) => Term::from_field_i64(field, n), crate::mapping::Typed::Str(s) => Term::from_field_text(field, &s), crate::mapping::Typed::Float(_) => unreachable!("ranges have no such column") };
            Box::new(RangeQuery::new(if from == every.0 { Bound::Unbounded } else { Bound::Included(term(from)) }, if to == every.1 { Bound::Unbounded } else { Bound::Included(term(to)) }))
        };
        let mut both: Vec<Q> = [(a, wanted.low), (b, wanted.high)].into_iter().filter(|(_, r)| *r != every).map(|(field, r)| side(field, r)).collect();
        let candidates = if self.outside(f) { none() } else { match both.len() { 0 => if self.nested.is_some() { all() } else { self.exists(&f.path)? }, 1 => both.remove(0), _ => Box::new(BooleanQuery::new(both.into_iter().map(|q| (Occur::Must, q)).collect())) } };
        Ok(Some(Found { field: Arc::new(f.clone()), candidates, look: look(wanted), score: 1.0 }))
    }
    /// Records with a range that has a value in it.
    pub fn around(&self, f: &FieldDef, v: &Value) -> Res<Option<Found>> {
        let o = serde_json::Map::from_iter([("gte".to_string(), v.clone()), ("lte".to_string(), v.clone())]);
        self.ranging(f, &o, ranges::Relation::Intersects)
    }
    /// The body of a [range] query, with how the ranges of a record have to be to it.
    pub fn relation(o: &mut Opts) -> Res<ranges::Relation> { o.remove("relation").filter(|r| !r.is_null()).map_or(Ok(ranges::Relation::Intersects), |r| ranges::Relation::named(&text(&r, "range")?)) }
    pub fn range_of(&self, body: &Value) -> Res<(String, Opts<'static>, ranges::Relation)> {
        let (name, mut o) = field_body(body, "range", "")?;
        let how = Self::relation(&mut o)?;
        Ok((name, o, how))
    }
}
