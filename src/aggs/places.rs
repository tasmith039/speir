//! Aggregations of places on the map: by how far they are, by squares of the map, and around where they are.
use super::metrics::Sum;
use super::tally::{First, Part, each_counted};
use super::terms::Often;
use super::values::{Col, Family, One, Vals, Wanted};
use super::*;
use crate::geo::{self, Bounds, Point};
use crate::mapping::{FieldDef, Type};
use crate::numbers::java_number;
use crate::places::read;
use crate::shapes::Parts;
use std::sync::Arc;

/// The ones that are only for places.
pub const PLACES: [&str; 5] = ["geo_distance", "geo_bounds", "geo_centroid", "geohash_grid", "geotile_grid"];

/// How the map is split into squares with a name: geohashes of so many letters, or the tiles of a zoom level.
pub struct Cells { tiles: bool, level: u32, bounds: Option<Bounds>, inside: Option<[u32; 4]> }
impl Cells {
    pub fn parse(tiles: bool, body: &Value) -> Res<Cells> {
        let wrong = |why: String| EsError::new(400, "x_content_parse_exception", format!("[{}] failed to parse field [precision]: {why}", if tiles { "geotile_grid" } else { "geohash_grid" }));
        let level = match body.get("precision").filter(|p| !p.is_null()) {
            None => if tiles { 7 } else { 5 },
            Some(p) => {
                let whole = p.as_f64().map(|n| n as i64).or_else(|| p.as_str()?.parse::<i32>().ok().map(i64::from));
                match whole { Some(n) => n, None if tiles => return Err(wrong(format!("For input string: \"{}\"", p.as_str().unwrap_or_default()))), None => geo::hash_letters(geo::length(p, 1.0).map_err(|e| wrong(e.reason))?) as i64 }
            }
        };
        let (least, most) = if tiles { (0, 29) } else { (1, 12) };
        if !(least..=most).contains(&level) { return Err(wrong(if tiles { format!("Invalid geotile_grid precision of {level}. Must be between 0 and 29.") } else { format!("Invalid geohash aggregation precision of {level}. Must be between 1 and 12.") })) }
        let level = level as u32;
        let bounds = body.get("bounds").filter(|b| !b.is_null()).map(Bounds::parse).transpose()?;
        if bounds.is_some_and(|b| [b.top, b.left, b.bottom, b.right].iter().any(|v| v.is_nan())) { return Err(EsError::new(400, "parse_exception", "failed to parse bounding box. it needs all four sides")) }
        let inside = bounds.filter(|_| tiles).map(|b| {
            // A tile that only touches the edge of the box isn't in it.
            let (from, to) = (Point { lat: b.top, lon: b.left }.snapped(), Point { lat: b.bottom, lon: b.right }.snapped());
            let ((left, top), (right, bottom)) = (geo::tile(from, level), geo::tile(to, level));
            let (west, north) = (|x| geo::col(geo::tile_west(x, level)), |y| geo::row(geo::tile_north(y, level)));
            [left + u32::from(west(left + 1) == geo::col(b.left)), right + u32::from(west(right) != geo::col(b.right)), top + u32::from(north(top + 1) == geo::row(b.top)), bottom + u32::from(north(bottom) != geo::row(b.bottom))]
        });
        Ok(Cells { tiles, level, bounds, inside })
    }
    /// The number of the square that a point is in.
    pub fn of(&self, code: i64) -> i64 {
        // All 12 letters take so many bits that Elasticsearch has those from "h" on before the others.
        if !self.tiles { let hash = geo::hash_code(code); return if self.level == 12 { (hash << 4) as i64 >> 4 } else { (hash >> (60 - 5 * self.level)) as i64 } }
        let (x, y) = geo::tile(Point::of(code), self.level);
        self.number(x, y)
    }
    fn number(&self, x: u32, y: u32) -> i64 { i64::from(self.level) << 58 | i64::from(x) << 29 | i64::from(y) }
    pub fn name(&self, cell: i64) -> String {
        if self.tiles { format!("{}/{}/{}", cell >> 58, cell >> 29 & 0x1fff_ffff, cell & 0x1fff_ffff) } else { geo::hash_text((cell as u64) << (60 - 5 * self.level), self.level as usize) }
    }
    /// A tile by its name.
    pub fn read(&self, name: &str) -> Res<i64> { let (zoom, x, y) = geo::tile_name(name)?; Ok(Cells { level: zoom, tiles: true, bounds: None, inside: None }.number(x, y)) }
    /// Whether a square has something in the bounds that were asked for.
    pub fn wants(&self, cell: i64) -> bool {
        let Some(b) = self.bounds else { return true };
        let around = b.right < b.left;
        if let Some([left, right, top, bottom]) = self.inside {
            let (x, y) = ((cell >> 29 & 0x1fff_ffff) as u32, (cell & 0x1fff_ffff) as u32);
            return b.bottom <= geo::LAST_TILE && b.top >= -geo::LAST_TILE && y >= top && y < bottom && if around { x >= left || x < right } else { x >= left && x < right }
        }
        let s = geo::hash_square(&self.name(cell)).expect("it's one of ours");
        let (low, high) = ((s.low.0 as f64 * geo::LAT, s.low.1 as f64 * geo::LON), ((s.high.0 + 1) as f64 * geo::LAT, (s.high.1 + 1) as f64 * geo::LON));
        b.top > low.0 && b.bottom < high.0 && if around { b.left < high.1 || b.right > low.1 } else { b.left < high.1 && b.right > low.1 }
    }
    /// The squares that a field's points are in, instead of the points.
    pub fn columns(self: &Arc<Self>, cols: Vec<Vals>) -> Vec<Vals> {
        cols.into_iter().map(|v| {
            let one = |m: &One| match m { One::Int(n) => One::Int(self.of(*n)), m => m.clone() };
            let cells = self.clone();
            Vals { col: Rc::new(match &*v.col { Col::Int(c, scale) => Col::Int(c.through(move |n| cells.of(n)), *scale), Col::Same(m) => Col::Same(one(m)), _ => Col::Empty }), missing: v.missing.as_ref().map(one) }
        }).collect()
    }
}

/// The smallest box around some places, on both sides of the prime meridian: it may be shorter to go around the back.
#[derive(Default)]
struct Around { rows: Option<(f64, f64)>, west: Option<(f64, f64)>, east: Option<(f64, f64)> }
impl Around {
    fn wider(side: &mut Option<(f64, f64)>, low: f64, high: f64) { *side = Some(side.map_or((low, high), |(a, b)| (a.min(low), b.max(high)))) }
    fn point(&mut self, p: Point) { Self::wider(&mut self.rows, p.lat, p.lat); Self::wider(if p.lon < 0.0 { &mut self.west } else { &mut self.east }, p.lon, p.lon) }
    fn shapes(&mut self, parts: &Parts) {
        for s in parts.extents() {
            let (low, high) = (Point { lat: s.low.0 as f64 * geo::LAT, lon: s.low.1 as f64 * geo::LON }, Point { lat: s.high.0 as f64 * geo::LAT, lon: s.high.1 as f64 * geo::LON });
            Self::wider(&mut self.rows, low.lat, high.lat);
            if low.lon < 0.0 { Self::wider(&mut self.west, low.lon, high.lon.min(0.0)) }
            if high.lon >= 0.0 { Self::wider(&mut self.east, low.lon.max(0.0), high.lon) }
        }
    }
    fn json(&self, wrap: bool) -> Value {
        let Some((bottom, top)) = self.rows else { return json!({}) };
        let (left, right) = match (self.west, self.east) {
            (Some(w), Some(e)) => if wrap && e.1 - w.0 > (180.0 - e.0) - (-180.0 - w.1) { (e.0, w.1) } else { (w.0, e.1) },
            (one, other) => one.or(other).unwrap_or_default(),
        };
        json!({"bounds": {"top_left": {"lat": top, "lon": left}, "bottom_right": {"lat": bottom, "lon": right}}})
    }
}

impl Agg<'_> {
    /// The field, which is one of points where it isn't mapped.
    fn place_field(&self) -> Res<Wanted<'_>> {
        let mut w = self.fields(self.body)?;
        for f in &mut w.fields { f.get_or_insert_with(|| Arc::new(FieldDef::unmapped("", Type::Point { height: true }))); }
        Ok(w)
    }

    pub fn geo_distance(&self) -> Res<Value> {
        self.check(&["field", "origin", "ranges", "unit", "distance_type", "keyed", "missing"])?;
        let ranges = self.body.get("ranges").map_or(Ok(&[][..]), |r| r.as_array().map(Vec::as_slice).ok_or_else(|| EsError::parse("[geo_distance] needs [ranges], a list")))?;
        let mut spans = vec![];
        for r in ranges {
            let r = r.as_object().ok_or_else(|| EsError::parse("each range must be an object"))?;
            if let Some(k) = r.keys().find(|k| !["from", "to", "key"].contains(&k.as_str())) { return Err(EsError::parse(format!("Failed to parse object: unknown field [{k}] found"))) }
            let end = |k: &str| r.get(k).filter(|v| !v.is_null()).map(|v| values::number(v).ok_or_else(|| EsError::new(400, "number_format_exception", format!("For input string: {v}")))).transpose();
            let (from, to) = (end("from")?.unwrap_or(0.0), end("to")?.filter(|t| t.is_finite()));
            let key = r.get("key").and_then(Value::as_str).map_or_else(|| format!("{}-{}", if from == 0.0 { "*".into() } else { java_number(from) }, to.map_or("*".into(), java_number)), str::to_string);
            spans.push((from, to, key));
        }
        let unit = match self.body.get("unit") { None | Some(Value::Null) => 1.0, Some(u) => geo::unit(u.as_str().unwrap_or_default()).map_err(|e| EsError::new(400, "x_content_parse_exception", format!("[geo_distance] failed to parse field [unit]: {}", e.reason)))? };
        let plane = match self.body.get("distance_type").and_then(Value::as_str).map(str::to_lowercase).as_deref() { None | Some("arc") => false, Some("plane") => true, Some(t) => return Err(EsError::new(400, "x_content_parse_exception", format!("[geo_distance] failed to parse field [distance_type]: No geo distance for [{t}]"))) };
        let origin = self.body.get("origin").filter(|o| !o.is_null()).map(|o| geo::point(o, true)).transpose()?;
        if spans.is_empty() { return Err(EsError::bad(format!("No [ranges] specified for the [{}] aggregation", self.name))) }
        let origin = origin.ok_or_else(|| EsError::bad(format!("Aggregation [{}] must define an [origin].", self.name)))?;
        let keyed = self.yes("keyed")?;
        spans.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.unwrap_or(f64::INFINITY).total_cmp(&b.1.unwrap_or(f64::INFINITY))));
        let far = move |code: i64| { let p = Point::of(code); geo::in_unit(if plane { geo::flat(origin, p) } else { geo::distance(origin, p) }, unit) };
        let mut found = vec![nothing_like(self.docs); spans.len()];
        for (s, (v, docs)) in self.columns(&self.place_field()?)?.iter().zip(self.docs).enumerate() {
            let mut add = |d: u32, far: f64| for ((from, to, _), found) in spans.iter().zip(&mut found) { if far >= *from && to.is_none_or(|t| far < t) { found[s].push(d) } };
            let missing = match &v.missing { Some(One::Int(n)) => Some(far(*n)), _ => None };
            match &*v.col { Col::Int(c, _) => values::each_value(c, docs, missing, far, add), Col::Same(One::Int(n)) => { let far = far(*n); for d in docs { add(d, far) } } _ => {} }
        }
        let buckets = spans.into_iter().zip(found).map(|((from, to, key), docs)| {
            let mut head = json!({"from": from});
            if !keyed { head["key"] = json!(key) }
            if let Some(t) = to { head["to"] = json!(t) }
            Ok((key, self.bucket(head, &docs, self.seen)?))
        }).collect::<Res<_>>()?;
        self.list(json!({}), buckets, keyed)
    }

    pub fn geo_bounds(&self) -> Res<Value> {
        self.check(&["field", "wrap_longitude", "missing"])?;
        let wrap = self.body.get("wrap_longitude").is_none_or(Value::is_null) || self.yes("wrap_longitude")?;
        let mut all = Around::default();
        let w = self.place_field()?;
        if w.fields.iter().flatten().any(|f| matches!(f.ty, Type::Shape { .. })) {
            if w.missing.is_some() { return Err(EsError::unsupported("[missing] in [geo_bounds] on a [geo_shape]")) }
            let mut spans = self.over.spans.iter();
            let mut fields = w.fields.iter().flatten();
            self.over.each(|c| {
                let (f, span) = (fields.next().expect("one for each index"), spans.next().expect("one for each index").clone());
                if f.made.is_some() { return Err(EsError::unsupported(format!("[geo_bounds] on [{}], a runtime field in one index and a [geo_shape] in another", f.path))) }
                if f.nested.as_deref() != self.level.path() || f.slot.is_none() { return Ok(()) }
                for (s, reader) in span.zip(c.searcher.segment_readers()) {
                    let fast = reader.fast_fields();
                    if !matches!(f.ty, Type::Shape { .. }) { if let Some(col) = fast.column_opt::<i64>(f.values()?)? { for d in &self.docs[s] { if let Level::Objects { .. } = self.level { return Err(EsError::unsupported("[geo_bounds] on a field that's a [geo_point] in one index and a [geo_shape] in another")) } for v in col.values_for_doc(d) { all.point(Point::of(v)) } } } continue }
                    let Some(shapes) = fast.bytes(f.values()?)? else { continue };
                    match self.level {
                        Level::Records => for d in &self.docs[s] { all.shapes(&read(&shapes, d, &|_| true)) },
                        Level::Objects { first, .. } => {
                            let Some(objects) = c.mapping.objects_slot(f).map(|o| fast.column_opt::<i64>(o)).transpose()?.flatten() else { continue };
                            let mut record = 0;
                            for o in &self.docs[s] {
                                record = values::record_of(&first[s], o, record);
                                let own = i64::from(o - first[s][record as usize]);
                                all.shapes(&read(&shapes, record, &|i| objects.values_for_doc(record).nth(i) == Some(own)));
                            }
                        }
                    }
                }
                Ok(())
            })?;
        } else {
            for (v, docs) in self.columns(&w)?.iter().zip(self.docs) { self.each_point(v, docs, |p| all.point(p)) }
        }
        Ok(all.json(wrap))
    }
    fn each_point(&self, v: &Vals, docs: &Docs, mut f: impl FnMut(Point)) {
        let missing = match &v.missing { Some(One::Int(n)) => Some(Point::of(*n)), _ => None };
        match &*v.col { Col::Int(c, _) => values::each_value(c, docs, missing, Point::of, |_, p| f(p)), Col::Same(One::Int(n)) => for _ in docs { f(Point::of(*n)) }, _ => {} }
    }
    /// The middle, as the average of the coordinates.
    pub fn geo_centroid(&self) -> Res<Value> {
        self.check(&["field", "missing"])?;
        let (mut lat, mut lon, mut n) = (Sum::default(), Sum::default(), 0u64);
        for (v, docs) in self.columns(&self.place_field()?)?.iter().zip(self.docs) { self.each_point(v, docs, |p| { lat.add(p.lat); lon.add(p.lon); n += 1 }) }
        Ok(if n == 0 { json!({"count": 0}) } else { json!({"location": {"lat": lat.value / n as f64, "lon": lon.value / n as f64}, "count": n}) })
    }

    /// `geohash_grid` and `geotile_grid`.
    pub fn grid(&self) -> Res<Value> {
        self.check(&["field", "precision", "size", "shard_size", "bounds", "missing"])?;
        let size = self.whole_number("size", 1)?.unwrap_or(10_000);
        self.whole_number("shard_size", 1)?;
        let cells = Arc::new(Cells::parse(self.kind == "geotile_grid", self.body)?);
        let w = self.place_field()?;
        let cols = cells.columns(self.columns(&w)?);
        let mut first = First::new(size, |a: &(u64, One), b: &(u64, One)| b.cmp(a));
        each_counted(&[Part { cols: &cols, docs: self.docs, counts: true }], Family::Int, Often::Once, &mut |one, n| { if matches!(one, One::Int(c) if cells.wants(*c)) { first.add((n, one.clone())) } Ok(()) })?;
        let all = first.done();
        if self.subs.is_none() || all.len() > most_buckets() { self.over.count_buckets(all.len())? }
        let groups = if self.subs.is_some() { self.having_each(&w, &cols, &all.iter().map(|a| &a.1).collect::<Vec<_>>(), Family::Int)? } else { vec![] };
        let buckets = all.iter().enumerate().map(|(i, (n, k))| {
            let key = match k { One::Int(c) => cells.name(*c), _ => String::new() };
            let head = json!({"key": key});
            Ok((key, if self.subs.is_some() { self.bucket_of(head, &groups[i])? } else { let mut b = head; b["doc_count"] = json!(n); b }))
        }).collect::<Res<_>>()?;
        self.list(json!({}), buckets, false)
    }
}
